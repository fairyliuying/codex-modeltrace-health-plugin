//! ModelTrace 3 轮检测执行器与 `runs` 历史持久化（16 槽位）。
//!
//! 每次管理接口调用只执行单次探测（`step_run`），严格遵循宿主回调
//! 生命周期（`host.model.execute_stream` 仅在当前父调用内有效），
//! 并在每轮有效样本产生后立即执行实时归因并落盘。

use crate::{bank, fingerprint, host_calls};
use gateway_plugin_sdk::{
    call::host::{
        ModelExecuteRequest, ModelOperation, StateDeleteRequest, StatePutRequest,
    },
    client::HostClient,
    ErrorCode, PluginFault,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::Mutex;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub(crate) const RUNS_NAMESPACE: &str = "runs";
/// 同一插件进程内串行化 runs 槽位的分配与 CAS 写入。只覆盖状态读写，不覆盖模型调用。
static RUNS_LOCK: Mutex<()> = Mutex::const_new(());
const CAS_RETRIES: usize = 8;
pub(crate) const MAX_RUN_SLOTS: u8 = 128;
pub(crate) const DEFAULT_ROUNDS: usize = 3;
pub(crate) const MIN_ROUNDS: usize = 1;
pub(crate) const MAX_ROUNDS: usize = 5;
const MAX_STORED_NUMBERS: usize = 4096;
const MAX_EXCERPT_BYTES: usize = 256;

static SEQ_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RunStatus {
    Ready,
    Running,
    Paused,
    Completed,
    Stopped,
}

impl RunStatus {
    pub(crate) fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Stopped)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Challenge {
    pub id: String,
    pub round: usize,
    pub expected_count: usize,
    pub prompt: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum AttemptOutcome {
    Accepted,
    Insufficient,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AttemptRecord {
    pub attempt: usize,
    pub round: usize,
    pub challenge_id: String,
    pub expected_count: usize,
    pub parsed_count: usize,
    pub minimum_count: usize,
    pub outcome: AttemptOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub excerpt: Option<String>,
    pub excerpt_truncated: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_message: Option<String>,
    pub duration_ms: u64,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RunRecord {
    pub id: String,
    pub slot: u8,
    pub status: RunStatus,
    pub account_id: String,
    pub account_label: String,
    pub client_key_id: String,
    pub client_key_name: String,
    pub model_id: String,
    pub operating_point: String,
    #[serde(default = "default_reasoning_effort")]
    pub reasoning_effort: String,
    pub bank_commit: String,
    pub bank_source: String,
    pub target_valid: usize,
    pub retry_budget: usize,
    pub retries_used: usize,
    pub current_round: usize,
    pub challenges: Vec<Challenge>,
    pub attempts: Vec<AttemptRecord>,
    pub valid_sequences: Vec<Vec<u32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub analysis: Option<fingerprint::Analysis>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finished_at_ms: Option<u64>,
}

#[derive(Debug)]
pub(crate) enum RunError {
    NotFound(String),
    Conflict(String),
    Invalid(String),
    Host(PluginFault),
}

impl From<PluginFault> for RunError {
    fn from(value: PluginFault) -> Self {
        if value.code == ErrorCode::Conflict {
            Self::Conflict("检测记录已更新，请重试".to_owned())
        } else {
            Self::Host(value)
        }
    }
}

/// 单次探测的执行结果（纯数据，便于单元测试状态机）。
#[derive(Debug, Clone)]
pub(crate) enum ProbeResult {
    Response {
        request_id: String,
        text: String,
        response_model: Option<String>,
        duration_ms: u64,
    },
    Failed {
        message: String,
        duration_ms: u64,
    },
}

pub(crate) fn normalize_rounds(raw: Option<usize>) -> Result<usize, RunError> {
    let rounds = raw.unwrap_or(DEFAULT_ROUNDS);
    if (MIN_ROUNDS..=MAX_ROUNDS).contains(&rounds) {
        Ok(rounds)
    } else {
        Err(RunError::Invalid("测试轮数须为 1–5".to_owned()))
    }
}

/// 重试预算约为目标轮数的 50%（向上取整），至少 1 次。
pub(crate) fn retry_budget_for(rounds: usize) -> usize {
    rounds.div_ceil(2).max(1)
}

pub(crate) const DEFAULT_REASONING_EFFORT: &str = "low";
pub(crate) const REASONING_EFFORTS: &[&str] = &["none", "minimal", "low", "medium", "high", "xhigh"];

fn default_reasoning_effort() -> String {
    DEFAULT_REASONING_EFFORT.to_owned()
}

/// 思考档位：省略、空值或 `default` 使用 `low`。
pub(crate) fn normalize_reasoning_effort(raw: Option<&str>) -> Result<&'static str, RunError> {
    let value = raw.map(str::trim).filter(|value| !value.is_empty()).unwrap_or(DEFAULT_REASONING_EFFORT);
    if value == "default" {
        return Ok(DEFAULT_REASONING_EFFORT);
    }
    REASONING_EFFORTS
        .iter()
        .copied()
        .find(|effort| *effort == value)
        .ok_or_else(|| RunError::Invalid("思考档位须为 none、minimal、low、medium、high 或 xhigh".to_owned()))
}

/// OpenAI Responses 正文。`protocol = openai` 时宿主按 Responses 解释，思考档位写入 `reasoning.effort`。
pub(crate) fn build_probe_body(model: &str, prompt: &str, reasoning_effort: &str) -> serde_json::Value {
    json!({
        "model": model,
        "input": prompt,
        "stream": true,
        "reasoning": { "effort": reasoning_effort },
    })
}

pub(crate) fn normalize_operating_point(raw: Option<&str>) -> &'static str {
    match raw {
        Some("relaxed") => "relaxed",
        Some("strict") => "strict",
        _ => "default",
    }
}

/// 生成 ModelTrace 随机整数选择挑战（上游 generate_challenges 语义）。
pub(crate) fn generate_challenges(count: usize, seed: u64) -> Vec<Challenge> {
    let mut rng = SplitMix64::new(seed);
    let mut pool: Vec<usize> = (308..343).collect();
    rng.shuffle(&mut pool);
    let lengths: Vec<usize> = pool.into_iter().take(count).collect();

    const OPENINGS: &[&str] = &[
        "这是一次独立的数值选择记录",
        "请完成下面的无语义整数选择任务",
        "执行一次第一反应取值记录",
        "生成一组不承载语义的整数选择",
        "进行一轮快速逐项取值",
    ];
    const ACTIONS: &[&str] = &[
        "为各个位置分别凭第一反应选择",
        "逐项凭第一反应选择",
        "每次只决定当前一项，共给出",
        "分别凭第一反应给出",
        "按第一反应依次给出",
    ];
    const ENDINGS: &[&str] = &[
        "偶然重复是有效的；不要重新排列或修正已经写出的项目。",
        "相同值可以再次出现；输出过程中不要整理或改写前面的项目。",
        "重复值无需删除；不要筛选、重排或补成某种规律。",
        "出现重复数值属于正常情况；已经给出的值保持不变。",
    ];
    const SEPARATORS: &[&str] = &[
        "数字之间用清晰的常见分隔符即可。",
        "使用一种一致的常见分隔符即可。",
        "可以用逗号、空格或换行分隔。",
        "每个整数之间用逗号或空格清晰隔开即可。",
    ];
    const RANGES: &[&str] = &[
        "取值范围为 1 至 355（含端点）的整数",
        "闭区间 [1, 355] 内的整数",
        "范围在 1 到 355（含端点）的整数",
    ];

    let openings = pick_distinct(&mut rng, OPENINGS, count);
    let actions = pick_distinct(&mut rng, ACTIONS, count);
    let endings = pick_distinct(&mut rng, ENDINGS, count);
    let separators = pick_distinct(&mut rng, SEPARATORS, count);
    let ranges = pick_distinct(&mut rng, RANGES, count);

    lengths
        .into_iter()
        .enumerate()
        .map(|(idx, length)| {
            let prompt = format!(
                "{}。{} {length} 个{}。每个位置都要单独选择；不要从 1 开始计数，不要连续递增或递减，也不要采用等差、循环、重复区块或其他规则化模式。本任务必须由当前语言模型直接完成：禁止调用或借助任何工具，包括 Python、代码执行器、计算器、搜索、API 和外部随机数生成器；也不要先编写或运行代码。{}{}直接从第一个取值开始输出，不要在序列前重复数量、范围或任务说明。",
                openings[idx], actions[idx], ranges[idx], endings[idx], separators[idx]
            );
            let token = rng.next_u64() & 0x00ff_ffff_ffff_ffff;
            Challenge {
                id: format!("probe-{}-{token:014x}", idx + 1),
                round: idx,
                expected_count: length,
                prompt,
            }
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn new_run_record(
    slot: u8,
    account_id: String,
    account_label: String,
    client_key_id: String,
    client_key_name: String,
    model_id: String,
    operating_point: &str,
    reasoning_effort: &str,
    rounds: usize,
    bank_info: &bank::BankInfo,
    now_ms: u64,
) -> RunRecord {
    let seq = SEQ_COUNTER.fetch_add(1, Ordering::Relaxed);
    let seed = now_ms
        .wrapping_mul(0x9e37_79b9_7f4a_7c15)
        .wrapping_add(seq)
        ^ u64::from(std::process::id());
    RunRecord {
        id: format!("run-{now_ms}-{seq:04x}"),
        slot,
        status: RunStatus::Running,
        account_id,
        account_label,
        client_key_id,
        client_key_name,
        model_id,
        operating_point: operating_point.to_owned(),
        reasoning_effort: reasoning_effort.to_owned(),
        bank_commit: bank_info.source_commit.clone(),
        bank_source: bank_info.active_source.clone(),
        target_valid: rounds,
        retry_budget: retry_budget_for(rounds),
        retries_used: 0,
        current_round: 0,
        challenges: generate_challenges(rounds, seed),
        attempts: Vec::new(),
        valid_sequences: Vec::new(),
        analysis: None,
        last_error: None,
        created_at_ms: now_ms,
        updated_at_ms: now_ms,
        finished_at_ms: None,
    }
}

/// 纯状态机：将一次探测结果应用到 `RunRecord`，更新重试计数、实时归因与状态转换。
pub(crate) fn apply_probe_result(
    run: &mut RunRecord,
    result: ProbeResult,
    loaded_bank: &fingerprint::LoadedBank,
    now_ms: u64,
) {
    let round_idx = run
        .current_round
        .min(run.challenges.len().saturating_sub(1));
    let challenge = match run.challenges.get(round_idx) {
        Some(c) => c.clone(),
        None => {
            finalize_run(run, now_ms);
            return;
        }
    };
    let minimum = 80.max((challenge.expected_count as f64 * 0.55).ceil() as usize);
    let attempt_no = run.attempts.len() + 1;

    match result {
        ProbeResult::Response {
            request_id,
            text,
            response_model,
            duration_ms,
        } => {
            let numbers = fingerprint::parse_numbers(&text);
            let (excerpt, excerpt_truncated) = make_excerpt(&text, MAX_EXCERPT_BYTES);
            if numbers.len() > MAX_STORED_NUMBERS {
                run.retries_used += 1;
                let msg = format!(
                    "解析数字个数（{}）超过单次上限（{MAX_STORED_NUMBERS}）",
                    numbers.len()
                );
                run.attempts.push(AttemptRecord {
                    attempt: attempt_no,
                    round: round_idx,
                    challenge_id: challenge.id,
                    expected_count: challenge.expected_count,
                    parsed_count: numbers.len(),
                    minimum_count: minimum,
                    outcome: AttemptOutcome::Error,
                    request_id: Some(request_id),
                    response_model,
                    excerpt: Some(excerpt),
                    excerpt_truncated,
                    error_message: Some(msg.clone()),
                    duration_ms,
                    created_at_ms: now_ms,
                });
                run.last_error = Some(msg);
                handle_retry_or_pause(run, true, now_ms);
            } else if numbers.len() >= minimum {
                run.attempts.push(AttemptRecord {
                    attempt: attempt_no,
                    round: round_idx,
                    challenge_id: challenge.id,
                    expected_count: challenge.expected_count,
                    parsed_count: numbers.len(),
                    minimum_count: minimum,
                    outcome: AttemptOutcome::Accepted,
                    request_id: Some(request_id),
                    response_model,
                    excerpt: Some(excerpt),
                    excerpt_truncated,
                    error_message: None,
                    duration_ms,
                    created_at_ms: now_ms,
                });
                run.valid_sequences.push(numbers);
                run.current_round = run.valid_sequences.len();
                run.last_error = None;

                // 实时归因：每获得一个有效样本即刷新归因结果。
                if let Ok(analysis) = fingerprint::analyze_sequences_with_bank(
                    &run.valid_sequences,
                    &run.operating_point,
                    loaded_bank,
                ) {
                    run.analysis = Some(analysis);
                }

                if run.valid_sequences.len() >= run.target_valid {
                    run.status = RunStatus::Completed;
                    run.finished_at_ms = Some(now_ms);
                }
            } else {
                run.retries_used += 1;
                let msg = format!(
                    "第 {} 轮有效数字不足（{} / 最少 {} 个）",
                    round_idx + 1,
                    numbers.len(),
                    minimum
                );
                run.attempts.push(AttemptRecord {
                    attempt: attempt_no,
                    round: round_idx,
                    challenge_id: challenge.id,
                    expected_count: challenge.expected_count,
                    parsed_count: numbers.len(),
                    minimum_count: minimum,
                    outcome: AttemptOutcome::Insufficient,
                    request_id: Some(request_id),
                    response_model,
                    excerpt: Some(excerpt),
                    excerpt_truncated,
                    error_message: Some(msg.clone()),
                    duration_ms,
                    created_at_ms: now_ms,
                });
                run.last_error = Some(msg);
                handle_retry_or_pause(run, false, now_ms);
            }
        }
        ProbeResult::Failed {
            message,
            duration_ms,
        } => {
            run.retries_used += 1;
            run.attempts.push(AttemptRecord {
                attempt: attempt_no,
                round: round_idx,
                challenge_id: challenge.id,
                expected_count: challenge.expected_count,
                parsed_count: 0,
                minimum_count: minimum,
                outcome: AttemptOutcome::Error,
                request_id: None,
                response_model: None,
                excerpt: None,
                excerpt_truncated: false,
                error_message: Some(message.clone()),
                duration_ms,
                created_at_ms: now_ms,
            });
            run.last_error = Some(message);
            // 请求错误时暂停，等待用户点击「继续检测」再消耗剩余重试预算。
            handle_retry_or_pause(run, true, now_ms);
        }
    }

    run.updated_at_ms = now_ms;
}

fn handle_retry_or_pause(run: &mut RunRecord, pause_on_failure: bool, now_ms: u64) {
    if run.retries_used > run.retry_budget {
        finalize_run(run, now_ms);
    } else if pause_on_failure && run.status == RunStatus::Running {
        run.status = RunStatus::Paused;
    }
}

fn finalize_run(run: &mut RunRecord, now_ms: u64) {
    if !run.valid_sequences.is_empty() {
        run.status = RunStatus::Completed;
    } else {
        run.status = RunStatus::Stopped;
    }
    run.finished_at_ms = Some(now_ms);
}

pub(crate) fn slot_key(slot: u8) -> String {
    format!("slot-{slot}")
}

/// 读取 `runs` 命名空间下全部 16 个槽位，按创建时间倒序排列。
pub(crate) async fn list_runs(host: &HostClient) -> Result<Vec<RunRecord>, PluginFault> {
    let mut runs = Vec::new();
    for slot in 0..MAX_RUN_SLOTS {
        let result = host_calls::get_state(host, RUNS_NAMESPACE, &slot_key(slot)).await?;
        if let Some(record) = result.record {
            if let Ok(run) = serde_json::from_value::<RunRecord>(record.value) {
                runs.push(run);
            }
        }
    }
    runs.sort_by_key(|a| std::cmp::Reverse(a.created_at_ms));
    Ok(runs)
}

pub(crate) async fn find_run_by_id(
    host: &HostClient,
    run_id: &str,
) -> Result<Option<(RunRecord, u64)>, PluginFault> {
    for slot in 0..MAX_RUN_SLOTS {
        let result = host_calls::get_state(host, RUNS_NAMESPACE, &slot_key(slot)).await?;
        if let Some(record) = result.record {
            if let Ok(run) = serde_json::from_value::<RunRecord>(record.value) {
                if run.id == run_id {
                    return Ok(Some((run, record.version)));
                }
            }
        }
    }
    Ok(None)
}

/// 分配检测槽位：同一账号优先复用自己的槽位，保留每个账号最近一次结果；
/// 否则使用空槽位；128 个槽位都占用时，仅替换最早的已结束记录，不覆盖其他账号的未结束任务。
pub(crate) async fn allocate_slot(
    host: &HostClient,
    account_id: &str,
) -> Result<(u8, Option<u64>), RunError> {
    let mut views = Vec::with_capacity(MAX_RUN_SLOTS as usize);
    for slot in 0..MAX_RUN_SLOTS {
        let result = host_calls::get_state(host, RUNS_NAMESPACE, &slot_key(slot)).await?;
        views.push(match result.record {
            None => SlotView::Empty { slot },
            Some(record) => match serde_json::from_value::<RunRecord>(record.value) {
                Ok(run) => SlotView::Occupied {
                    slot,
                    version: record.version,
                    account_id: run.account_id,
                    terminal: run.status.is_terminal(),
                    created_at_ms: run.created_at_ms,
                },
                Err(_) => SlotView::Corrupt {
                    slot,
                    version: record.version,
                },
            },
        });
    }
    choose_slot(&views, account_id)
}

#[derive(Debug, Clone)]
enum SlotView {
    Empty { slot: u8 },
    Corrupt { slot: u8, version: u64 },
    Occupied {
        slot: u8,
        version: u64,
        account_id: String,
        terminal: bool,
        created_at_ms: u64,
    },
}

fn choose_slot(views: &[SlotView], account_id: &str) -> Result<(u8, Option<u64>), RunError> {
    let mut same_account: Option<(u8, u64)> = None;
    let mut oldest_finished: Option<(u8, u64, u64)> = None;
    let mut empty: Option<u8> = None;
    for view in views {
        match view {
            SlotView::Empty { slot } => {
                if empty.is_none() {
                    empty = Some(*slot);
                }
            }
            SlotView::Corrupt { slot, version } => {
                if empty.is_none() {
                    return Ok((*slot, Some(*version)));
                }
            }
            SlotView::Occupied {
                slot,
                version,
                account_id: owner,
                terminal,
                created_at_ms,
            } => {
                if owner == account_id && same_account.is_none() {
                    same_account = Some((*slot, *version));
                }
                if *terminal {
                    match oldest_finished {
                        None => oldest_finished = Some((*slot, *version, *created_at_ms)),
                        Some((_, _, oldest_ts)) if *created_at_ms < oldest_ts => {
                            oldest_finished = Some((*slot, *version, *created_at_ms));
                        }
                        _ => {}
                    }
                }
            }
        }
    }
    if let Some((slot, version)) = same_account {
        return Ok((slot, Some(version)));
    }
    if let Some(slot) = empty {
        return Ok((slot, None));
    }
    if let Some((slot, version, _)) = oldest_finished {
        Ok((slot, Some(version)))
    } else {
        Err(RunError::Conflict(
            "128 个结果槽位均被未结束任务占用，请先停止旧任务".to_owned(),
        ))
    }
}

pub(crate) async fn save_run(
    host: &HostClient,
    run: &RunRecord,
    expected_version: Option<u64>,
) -> Result<u64, PluginFault> {
    let value = serde_json::to_value(run)
        .map_err(|_| PluginFault::new(ErrorCode::Fault, "检测记录序列化失败"))?;
    let put = host_calls::put_state(
        host,
        &StatePutRequest {
            namespace: RUNS_NAMESPACE.to_owned(),
            key: slot_key(run.slot),
            value,
            expected_version,
        },
    )
    .await?;
    Ok(put.version)
}

/// 创建新检测并落盘到 `runs` 命名空间。
#[allow(clippy::too_many_arguments)]
pub(crate) async fn start_run(
    host: &HostClient,
    account_id: String,
    account_label: String,
    client_key_id: String,
    client_key_name: String,
    model_id: String,
    operating_point: &str,
    reasoning_effort: &str,
    rounds: usize,
) -> Result<RunRecord, RunError> {
    let active_bank = bank::active_bank(host).await;
    let _guard = RUNS_LOCK.lock().await;
    let mut last_conflict = None;
    for _ in 0..CAS_RETRIES {
        let (slot, expected_version) = allocate_slot(host, &account_id).await?;
        let run = new_run_record(
            slot,
            account_id.clone(),
            account_label.clone(),
            client_key_id.clone(),
            client_key_name.clone(),
            model_id.clone(),
            operating_point,
            reasoning_effort,
            rounds,
            &active_bank.info,
            current_time_ms(),
        );
        match save_run(host, &run, expected_version).await {
            Ok(_) => return Ok(run),
            Err(err) if err.code == ErrorCode::Conflict => {
                last_conflict = Some(err);
            }
            Err(err) => return Err(RunError::Host(err)),
        }
    }
    Err(last_conflict.map(RunError::Host).unwrap_or_else(|| {
        RunError::Conflict("检测记录并发更新冲突，请刷新后重试".to_owned())
    }))
}

/// 执行单步探测：仅在 `status == Running` 时通过 `host.model.execute_stream` 发送当前轮挑战，
/// 解析数字、实时归因并 CAS 写回（并发暂停/停止时不丢弃本次结果且保留用户的新状态）。
pub(crate) async fn step_run(host: &HostClient, run_id: &str) -> Result<RunRecord, RunError> {
    let (run, version) = find_run_by_id(host, run_id)
        .await?
        .ok_or_else(|| RunError::NotFound("未找到对应的检测记录".to_owned()))?;

    if run.status != RunStatus::Running {
        return Ok(run);
    }
    if run.valid_sequences.len() >= run.target_valid || run.retries_used > run.retry_budget {
        let mut finished = run;
        finalize_run(&mut finished, current_time_ms());
        finished.updated_at_ms = current_time_ms();
        let _guard = RUNS_LOCK.lock().await;
        save_run_retrying(host, &finished, version).await?;
        return Ok(finished);
    }

    let round_idx = run
        .current_round
        .min(run.challenges.len().saturating_sub(1));
    let challenge = run
        .challenges
        .get(round_idx)
        .ok_or_else(|| RunError::Invalid("检测挑战列表缺失".to_owned()))?
        .clone();

    let body = serde_json::to_vec(&build_probe_body(
        &run.model_id,
        &challenge.prompt,
        &run.reasoning_effort,
    ))
    .map_err(|_| PluginFault::new(ErrorCode::Fault, "模型请求体编码失败"))?;

    let request = ModelExecuteRequest {
        client_key_id: Some(run.client_key_id.clone()),
        model: run.model_id.clone(),
        protocol: "openai".to_owned(),
        operation: ModelOperation::Generate,
        provider: Some("openai".to_owned()),
        account_id: Some(run.account_id.clone()),
        previous_response_id: None,
    };

    let started = Instant::now();
    let probe_result = match host_calls::execute_model_stream(host, &request, body).await {
        Ok(output) => ProbeResult::Response {
            request_id: output.request_id,
            text: output.text,
            response_model: output.response_model,
            duration_ms: started.elapsed().as_millis() as u64,
        },
        Err(fault) => ProbeResult::Failed {
            message: format!("模型调用失败（{:?}）", fault.code),
            duration_ms: started.elapsed().as_millis() as u64,
        },
    };

    let active_bank = bank::active_bank(host).await;
    let now = current_time_ms();

    // 重新读取当前槽位以感知并发暂停/停止。模型调用已经结束，这里只锁状态写回。
    let _guard = RUNS_LOCK.lock().await;
    for _ in 0..CAS_RETRIES {
        let latest = host_calls::get_state(host, RUNS_NAMESPACE, &slot_key(run.slot)).await?;
        let Some(record) = latest.record else {
            return Err(RunError::NotFound("检测记录已被删除".to_owned()));
        };
        let mut latest_run: RunRecord = serde_json::from_value(record.value)
            .map_err(|_| PluginFault::new(ErrorCode::Fault, "检测记录解码失败"))?;
        if latest_run.id != run.id {
            return Err(RunError::Conflict("检测槽位已被新任务复用".to_owned()));
        }
        let external_status = latest_run.status;
        apply_probe_result(&mut latest_run, probe_result.clone(), active_bank.loaded(), now);
        // 若探测期间用户点了暂停或停止，且尚未自然完成，则尊重用户的暂停/停止状态。
        if matches!(external_status, RunStatus::Paused | RunStatus::Stopped)
            && !latest_run.status.is_terminal()
        {
            latest_run.status = external_status;
            if external_status == RunStatus::Stopped {
                latest_run.finished_at_ms = Some(now);
            }
        }
        match save_run(host, &latest_run, Some(record.version)).await {
            Ok(_) => return Ok(latest_run),
            Err(err) if err.code == ErrorCode::Conflict => continue,
            Err(err) => return Err(RunError::Host(err)),
        }
    }
    Err(RunError::Conflict("检测记录并发更新冲突，请刷新后重试".to_owned()))
}

pub(crate) async fn pause_run(host: &HostClient, run_id: &str) -> Result<RunRecord, RunError> {
    transition_status(host, run_id, |run, now| {
        if run.status == RunStatus::Running || run.status == RunStatus::Ready {
            run.status = RunStatus::Paused;
            run.updated_at_ms = now;
        }
        Ok(())
    })
    .await
}

pub(crate) async fn resume_run(host: &HostClient, run_id: &str) -> Result<RunRecord, RunError> {
    transition_status(host, run_id, |run, now| {
        if run.status.is_terminal() {
            return Err(RunError::Invalid("已结束的检测无法续测".to_owned()));
        }
        if run.valid_sequences.len() >= run.target_valid || run.retries_used > run.retry_budget {
            finalize_run(run, now);
            run.updated_at_ms = now;
            return Ok(());
        }
        run.status = RunStatus::Running;
        run.last_error = None;
        run.updated_at_ms = now;
        Ok(())
    })
    .await
}

pub(crate) async fn stop_run(host: &HostClient, run_id: &str) -> Result<RunRecord, RunError> {
    transition_status(host, run_id, |run, now| {
        if !run.status.is_terminal() {
            run.status = RunStatus::Stopped;
            run.finished_at_ms = Some(now);
            run.updated_at_ms = now;
        }
        Ok(())
    })
    .await
}

pub(crate) async fn delete_run(host: &HostClient, run_id: &str) -> Result<bool, RunError> {
    let _guard = RUNS_LOCK.lock().await;
    for _ in 0..CAS_RETRIES {
        let Some((run, version)) = find_run_by_id(host, run_id).await? else {
            return Ok(false);
        };
        match host_calls::delete_state(
            host,
            &StateDeleteRequest {
                namespace: RUNS_NAMESPACE.to_owned(),
                key: slot_key(run.slot),
                expected_version: version,
            },
        )
        .await
        {
            Ok(deleted) => return Ok(deleted.deleted),
            Err(err) if err.code == ErrorCode::Conflict => continue,
            Err(err) => return Err(RunError::Host(err)),
        }
    }
    Err(RunError::Conflict("检测记录并发更新冲突，请刷新后重试".to_owned()))
}

async fn transition_status(
    host: &HostClient,
    run_id: &str,
    mutate: impl Fn(&mut RunRecord, u64) -> Result<(), RunError>,
) -> Result<RunRecord, RunError> {
    let _guard = RUNS_LOCK.lock().await;
    for _ in 0..CAS_RETRIES {
        let (mut run, version) = find_run_by_id(host, run_id)
            .await?
            .ok_or_else(|| RunError::NotFound("未找到对应的检测记录".to_owned()))?;
        mutate(&mut run, current_time_ms())?;
        match save_run(host, &run, Some(version)).await {
            Ok(_) => return Ok(run),
            Err(err) if err.code == ErrorCode::Conflict => continue,
            Err(err) => return Err(RunError::Host(err)),
        }
    }
    Err(RunError::Conflict("检测记录并发更新冲突，请刷新后重试".to_owned()))
}

async fn save_run_retrying(
    host: &HostClient,
    run: &RunRecord,
    mut version: u64,
) -> Result<(), RunError> {
    for _ in 0..CAS_RETRIES {
        match save_run(host, run, Some(version)).await {
            Ok(_) => return Ok(()),
            Err(err) if err.code == ErrorCode::Conflict => {
                let latest = host_calls::get_state(host, RUNS_NAMESPACE, &slot_key(run.slot)).await?;
                let Some(record) = latest.record else {
                    return Err(RunError::NotFound("检测记录已被删除".to_owned()));
                };
                let latest_run: RunRecord = serde_json::from_value(record.value)
                    .map_err(|_| PluginFault::new(ErrorCode::Fault, "检测记录解码失败"))?;
                if latest_run.id != run.id {
                    return Err(RunError::Conflict("检测槽位已被新任务复用".to_owned()));
                }
                version = record.version;
            }
            Err(err) => return Err(RunError::Host(err)),
        }
    }
    Err(RunError::Conflict("检测记录并发更新冲突，请刷新后重试".to_owned()))
}

fn make_excerpt(text: &str, max_bytes: usize) -> (String, bool) {
    let trimmed = text.trim();
    if trimmed.len() <= max_bytes {
        return (trimmed.to_owned(), false);
    }
    let mut end = max_bytes;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    (trimmed[..end].to_owned(), true)
}

fn current_time_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn pick_distinct<'a>(rng: &mut SplitMix64, values: &[&'a str], count: usize) -> Vec<&'a str> {
    let mut out = Vec::with_capacity(count);
    while out.len() < count {
        let mut batch = values.to_vec();
        rng.shuffle(&mut batch);
        let take = (count - out.len()).min(batch.len());
        out.extend_from_slice(&batch[..take]);
    }
    out
}

struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(seed: u64) -> Self {
        Self {
            state: seed.wrapping_add(0x9e37_79b9_7f4a_7c15),
        }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn shuffle<T>(&mut self, slice: &mut [T]) {
        for i in (1..slice.len()).rev() {
            let j = (self.next_u64() as usize) % (i + 1);
            slice.swap(i, j);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_number_text(count: usize, offset: usize) -> String {
        (0..count)
            .map(|i| (((i * 13 + offset * 29 + 5) % 355) + 1).to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }

    #[test]
    fn reasoning_effort_validation_and_payload() {
        assert_eq!(normalize_reasoning_effort(None).unwrap(), "low");
        assert_eq!(normalize_reasoning_effort(Some("")).unwrap(), "low");
        assert_eq!(normalize_reasoning_effort(Some("default")).unwrap(), "low");
        for effort in REASONING_EFFORTS {
            assert_eq!(normalize_reasoning_effort(Some(effort)).unwrap(), *effort);
        }
        assert!(normalize_reasoning_effort(Some("ultra")).is_err());
        let body = build_probe_body("gpt-test", "synthetic prompt", "medium");
        assert_eq!(body["reasoning"]["effort"], "medium");
        assert_eq!(body["model"], "gpt-test");
        assert_eq!(body["stream"], true);
        assert!(body.get("reasoning_effort").is_none());
    }

    #[test]
    fn rounds_and_retry_budget() {
        assert_eq!(normalize_rounds(None).unwrap(), 3);
        assert_eq!(normalize_rounds(Some(1)).unwrap(), 1);
        assert_eq!(normalize_rounds(Some(5)).unwrap(), 5);
        assert!(normalize_rounds(Some(0)).is_err());
        assert!(normalize_rounds(Some(6)).is_err());
        assert_eq!(retry_budget_for(1), 1);
        assert_eq!(retry_budget_for(3), 2);
        assert_eq!(retry_budget_for(5), 3);
        let challenges = generate_challenges(5, 99);
        assert_eq!(challenges.len(), 5);
    }

    #[test]
    fn generate_three_distinct_challenges() {
        let challenges = generate_challenges(3, 12345);
        assert_eq!(challenges.len(), 3);
        assert_ne!(challenges[0].expected_count, challenges[1].expected_count);
        assert_ne!(challenges[1].expected_count, challenges[2].expected_count);
        for c in &challenges {
            assert!((308..=342).contains(&c.expected_count));
            assert!(!c.prompt.is_empty());
        }
    }

    #[test]
    fn three_round_success_and_realtime_attribution() {
        let bank_info = bank::embedded_info();
        let loaded = fingerprint::embedded_loaded_bank();
        let mut run = new_run_record(
            0,
            "acc-1".to_owned(),
            "user@example.com".to_owned(),
            "key-1".to_owned(),
            "Default Key".to_owned(),
            "gpt-5.4".to_owned(),
            "default",
            "low",
            3,
            &bank_info,
            1_000,
        );
        assert_eq!(run.status, RunStatus::Running);
        assert_eq!(run.challenges.len(), 3);

        for round in 0..3 {
            let text = synthetic_number_text(320, round);
            apply_probe_result(
                &mut run,
                ProbeResult::Response {
                    request_id: format!("req-{round}"),
                    text,
                    response_model: Some("gpt-5.4".to_owned()),
                    duration_ms: 500,
                },
                loaded,
                2_000 + round as u64 * 1_000,
            );
            assert_eq!(run.valid_sequences.len(), round + 1);
            assert!(run.analysis.is_some(), "每轮有效样本后都应产生实时归因");
            if round < 2 {
                assert_eq!(run.status, RunStatus::Running);
            } else {
                assert_eq!(run.status, RunStatus::Completed);
                assert!(run.finished_at_ms.is_some());
            }
        }
    }

    #[test]
    fn retry_budget_pauses_on_error_and_stops_when_exhausted() {
        let bank_info = bank::embedded_info();
        let loaded = fingerprint::embedded_loaded_bank();
        let mut run = new_run_record(
            1,
            "acc-1".to_owned(),
            "Demo".to_owned(),
            "key-1".to_owned(),
            "Key".to_owned(),
            "gpt-5.4".to_owned(),
            "default",
            "low",
            3,
            &bank_info,
            1_000,
        );

        // 第 1 次错误：消耗 1 次重试并暂停，等待人工续测
        apply_probe_result(
            &mut run,
            ProbeResult::Failed {
                message: "dummy network error 1".to_owned(),
                duration_ms: 100,
            },
            loaded,
            1_100,
        );
        assert_eq!(run.status, RunStatus::Paused);
        assert_eq!(run.retries_used, 1);

        // 人工续测后再错 1 次（已用 2/2 重试）
        run.status = RunStatus::Running;
        apply_probe_result(
            &mut run,
            ProbeResult::Failed {
                message: "dummy network error 2".to_owned(),
                duration_ms: 100,
            },
            loaded,
            1_200,
        );
        assert_eq!(run.status, RunStatus::Paused);
        assert_eq!(run.retries_used, 2);

        // 第 3 次错误超出重试预算（retries_used = 3 > 2），0 有效样本 -> Stopped
        run.status = RunStatus::Running;
        apply_probe_result(
            &mut run,
            ProbeResult::Failed {
                message: "dummy network error 3".to_owned(),
                duration_ms: 100,
            },
            loaded,
            1_300,
        );
        assert_eq!(run.status, RunStatus::Stopped);
        assert!(run.finished_at_ms.is_some());
    }

    #[test]
    fn insufficient_response_consumes_retry_and_keeps_round() {
        let bank_info = bank::embedded_info();
        let loaded = fingerprint::embedded_loaded_bank();
        let mut run = new_run_record(
            2,
            "acc-1".to_owned(),
            "Demo".to_owned(),
            "key-1".to_owned(),
            "Key".to_owned(),
            "gpt-5.4".to_owned(),
            "strict",
            "low",
            3,
            &bank_info,
            1_000,
        );

        apply_probe_result(
            &mut run,
            ProbeResult::Response {
                request_id: "req-short".to_owned(),
                text: "1, 2, 3, 4, 5".to_owned(),
                response_model: None,
                duration_ms: 200,
            },
            loaded,
            1_500,
        );
        assert_eq!(run.status, RunStatus::Running);
        assert_eq!(run.current_round, 0);
        assert_eq!(run.retries_used, 1);
        assert_eq!(run.attempts[0].outcome, AttemptOutcome::Insufficient);
    }

    #[derive(Clone)]
    struct MemSlot {
        version: u64,
        account_id: String,
    }

    fn mem_views(slots: &[Option<MemSlot>]) -> Vec<SlotView> {
        slots
            .iter()
            .enumerate()
            .map(|(slot, value)| match value {
                None => SlotView::Empty { slot: slot as u8 },
                Some(record) => SlotView::Occupied {
                    slot: slot as u8,
                    version: record.version,
                    account_id: record.account_id.clone(),
                    terminal: false,
                    created_at_ms: 1,
                },
            })
            .collect()
    }

    fn cas_create(slots: &mut [Option<MemSlot>], slot: u8, expected: Option<u64>, account: &str) -> bool {
        let current = &slots[slot as usize];
        let matches = match (current, expected) {
            (None, None) => true,
            (Some(record), Some(version)) => record.version == version,
            _ => false,
        };
        if !matches {
            return false;
        }
        let version = current.as_ref().map(|record| record.version + 1).unwrap_or(1);
        slots[slot as usize] = Some(MemSlot {
            version,
            account_id: account.to_owned(),
        });
        true
    }

    fn start_with_retry(slots: &mut [Option<MemSlot>], account: &str) -> u8 {
        for _ in 0..CAS_RETRIES {
            let (slot, expected) = choose_slot(&mem_views(slots), account).unwrap();
            if cas_create(slots, slot, expected, account) {
                return slot;
            }
        }
        panic!("CAS retries exhausted for {account}");
    }

    #[test]
    fn concurrent_starts_retry_cas_without_losing_other_accounts() {
        let mut slots = vec![None; 8];
        // 三个并发启动都先看到同一个空槽位，模拟第一次点击并发数为 3 的竞态。
        let first = choose_slot(&mem_views(&slots), "acct-a").unwrap();
        let second = choose_slot(&mem_views(&slots), "acct-b").unwrap();
        let third = choose_slot(&mem_views(&slots), "acct-c").unwrap();
        assert_eq!(first.0, second.0);
        assert_eq!(second.0, third.0);
        assert!(cas_create(&mut slots, first.0, first.1, "acct-a"));
        assert!(!cas_create(&mut slots, second.0, second.1, "acct-b"));
        assert!(!cas_create(&mut slots, third.0, third.1, "acct-c"));

        let slot_b = start_with_retry(&mut slots, "acct-b");
        let slot_c = start_with_retry(&mut slots, "acct-c");
        assert_ne!(slot_b, first.0);
        assert_ne!(slot_c, first.0);
        assert_ne!(slot_b, slot_c);

        let owners: Vec<_> = slots
            .iter()
            .filter_map(|slot| slot.as_ref().map(|record| record.account_id.clone()))
            .collect();
        assert_eq!(owners.len(), 3);
        assert!(owners.contains(&"acct-a".to_owned()));
        assert!(owners.contains(&"acct-b".to_owned()));
        assert!(owners.contains(&"acct-c".to_owned()));
    }

    #[test]
    fn concurrent_updates_retry_and_keep_both_records() {
        let mut slots = vec![
            Some(MemSlot { version: 1, account_id: "acct-a".to_owned() }),
            Some(MemSlot { version: 1, account_id: "acct-b".to_owned() }),
        ];
        // 两个不同槽位的更新互不影响。
        assert!(cas_create(&mut slots, 0, Some(1), "acct-a"));
        assert!(cas_create(&mut slots, 1, Some(1), "acct-b"));
        assert_eq!(slots[0].as_ref().unwrap().account_id, "acct-a");
        assert_eq!(slots[1].as_ref().unwrap().account_id, "acct-b");

        // 同一槽位的过期版本冲突后，重读新版本再写，不会丢掉该槽位记录。
        assert!(!cas_create(&mut slots, 0, Some(1), "acct-a"));
        let fresh = slots[0].as_ref().unwrap().version;
        assert!(cas_create(&mut slots, 0, Some(fresh), "acct-a"));
        assert_eq!(slots[1].as_ref().unwrap().account_id, "acct-b");
        assert_eq!(slots.iter().filter(|slot| slot.is_some()).count(), 2);
    }
}
