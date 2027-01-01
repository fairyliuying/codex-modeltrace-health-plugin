//! 管理页面后端：快照、模型列表、检测执行（3 轮发题 / 暂停 / 续测 / 停止 / 历史），
//! 以及指纹库检查更新、热更新（分片持久化 + v6_portable 兼容门禁）与回滚。

use crate::{bank, cooling, host_calls, runner, settings};
use gateway_plugin_sdk::{
    call::{
        host::StatePutRequest,
        management::{
            ManagementPage, ManagementRegistration, ManagementRequest, ManagementResource,
            ManagementResponse, ManagementRoute,
        },
    },
    client::{TypedCall, TypedReply},
    ErrorCode, PluginFault,
};
use serde::{Deserialize, Serialize};
use serde_json::json;

const JSON_CONTENT_TYPE: &str = "application/json";

type ApiResult = Result<TypedReply<ManagementResponse>, ApiError>;

pub(crate) fn registration() -> ManagementRegistration {
    let get = |path: &str| ManagementRoute {
        method: "GET".to_owned(),
        path: path.to_owned(),
        request_content_types: Vec::new(),
        response_content_types: vec![JSON_CONTENT_TYPE.to_owned()],
    };
    let post = |path: &str| ManagementRoute {
        method: "POST".to_owned(),
        path: path.to_owned(),
        request_content_types: vec![JSON_CONTENT_TYPE.to_owned()],
        response_content_types: vec![JSON_CONTENT_TYPE.to_owned()],
    };
    ManagementRegistration {
        routes: vec![
            get("api/snapshot"),
            post("api/models"),
            post("api/settings"),
            post("api/cooling/config"),
            post("api/cooling/move"),
            get("api/groups"),
            get("api/bank"),
            post("api/bank/check-update"),
            post("api/bank/update"),
            post("api/bank/rollback"),
            get("api/runs"),
            post("api/runs/start"),
            post("api/runs/step"),
            post("api/runs/pause"),
            post("api/runs/resume"),
            post("api/runs/stop"),
            post("api/runs/delete"),
        ],
        resources: ["web/index.html", "web/app.js", "web/app.css"]
            .into_iter()
            .map(|path| ManagementResource {
                path: path.to_owned(),
                public: false,
            })
            .collect(),
        pages: vec![ManagementPage {
            id: "modeltrace-health".to_owned(),
            title: "账号模型体检".to_owned(),
            description: Some("使用 ModelTrace 行为指纹检测账号模型".to_owned()),
            entry: "web/index.html".to_owned(),
            icon: None,
        }],
        callbacks: Vec::new(),
    }
}

pub(crate) async fn handle(
    call: TypedCall<ManagementRequest>,
) -> Result<TypedReply<ManagementResponse>, PluginFault> {
    route(call).await.or_else(ApiError::into_reply)
}

async fn route(call: TypedCall<ManagementRequest>) -> ApiResult {
    if !call.request.query.is_empty() {
        return Err(ApiError::invalid("此接口不支持查询参数"));
    }
    match (call.request.method.as_str(), call.request.path.as_str()) {
        ("GET", "api/snapshot") => snapshot(call).await,
        ("GET", "api/groups") => {
            require_empty_body(&call)?;
            let data = load_group_data(&call.host).await;
            json_reply(&GroupsResponse {
                accounts: data
                    .accounts
                    .iter()
                    .map(|(id, groups)| {
                        (
                            id.clone(),
                            GroupAccount {
                                group_ids: groups.iter().map(|g| g.id.clone()).collect(),
                                can_restore: data.origins.can_restore(
                                    id,
                                    &groups.iter().map(|g| g.id.clone()).collect::<Vec<_>>(),
                                ),
                                groups: groups.clone(),
                            },
                        )
                    })
                    .collect(),
                group_options: data.options,
                cooling_group_id: data.cooling_group_id,
                groups_error: data.error,
                groups_available: data.available,
                cooling_available: data.admin_available,
            })
        }
        ("POST", "api/cooling/config") => {
            let request: cooling::Config = decode_json(&call)?;
            let config = cooling::save_config(&call.host, request).await?;
            json_reply(&config)
        }
        ("POST", "api/cooling/move") => {
            let request: cooling::MoveRequest = decode_json(&call)?;
            let result = cooling::move_account(&call.host, request).await?;
            json_reply(&result)
        }
        ("POST", "api/models") => list_models(call).await,
        ("POST", "api/settings") => save_settings(call).await,
        ("GET", "api/bank") => {
            require_empty_body(&call)?;
            let active = bank::active_bank(&call.host).await;
            json_reply(&active.info)
        }
        ("POST", "api/bank/check-update") => check_bank_update(call).await,
        ("POST", "api/bank/update") => update_bank(call).await,
        ("POST", "api/bank/rollback") => rollback_bank(call).await,
        ("GET", "api/runs") => list_runs(call).await,
        ("POST", "api/runs/start") => start_run(call).await,
        ("POST", "api/runs/step") => step_run(call).await,
        ("POST", "api/runs/pause") => pause_run(call).await,
        ("POST", "api/runs/resume") => resume_run(call).await,
        ("POST", "api/runs/stop") => stop_run(call).await,
        ("POST", "api/runs/delete") => delete_run(call).await,
        _ => Err(ApiError::new(404, "not_found", "未找到插件管理接口")),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotResponse {
    accounts: Vec<AccountSummary>,
    keys: Vec<KeySummary>,
    bank: bank::BankInfo,
    last_update_check: Option<bank::BankCheckState>,
    runs: Vec<runner::RunRecord>,
    settings: Option<settings::Settings>,
    settings_error: Option<String>,
    groups_available: bool,
    group_options: Vec<cooling::GroupOption>,
    cooling_group_id: String,
    groups_error: Option<String>,
    cooling_available: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountSummary {
    account_id: String,
    name: String,
    email: Option<String>,
    plan_type: Option<String>,
    group_ids: Vec<String>,
    groups: Vec<cooling::Group>,
    can_restore: bool,
    enabled: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct KeySummary {
    id: String,
    name: String,
    enabled: bool,
}

struct GroupData {
    accounts: std::collections::HashMap<String, Vec<cooling::Group>>,
    options: Vec<cooling::GroupOption>,
    cooling_group_id: String,
    origins: cooling::OriginIndex,
    available: bool,
    admin_available: bool,
    error: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GroupAccount {
    group_ids: Vec<String>,
    groups: Vec<cooling::Group>,
    can_restore: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GroupsResponse {
    accounts: std::collections::HashMap<String, GroupAccount>,
    group_options: Vec<cooling::GroupOption>,
    cooling_group_id: String,
    groups_error: Option<String>,
    groups_available: bool,
    cooling_available: bool,
}

async fn load_group_data(host: &gateway_plugin_sdk::client::HostClient) -> GroupData {
    let mut errors = Vec::new();
    let options = match cooling::list_groups(host).await {
        Ok(options) => options,
        Err(err) => {
            errors.push(format!("读取分组名称失败：{}", cooling::error_text(&err)));
            Vec::new()
        }
    };
    let (accounts, available, admin_available) = match cooling::account_groups(host).await {
        Ok(mut accounts) => {
            for groups in accounts.values_mut() {
                for group in groups {
                    if let Some(option) = options.iter().find(|option| option.id == group.id) {
                        if !option.name.trim().is_empty() {
                            group.name = option.name.clone();
                        }
                    }
                }
            }
            (accounts, true, true)
        }
        Err(err) => {
            errors.push(format!("读取账号分组失败：{}", cooling::error_text(&err)));
            match host_calls::list_account_groups(host).await {
                Ok(fallback) => (
                    fallback
                        .into_iter()
                        .map(|(id, groups)| {
                            let groups = groups
                                .into_iter()
                                .map(|group_id| {
                                    let name = options
                                        .iter()
                                        .find(|option| option.id == group_id)
                                        .map(|option| option.name.clone())
                                        .unwrap_or_else(|| group_id.clone());
                                    cooling::Group { id: group_id, name }
                                })
                                .collect();
                            (id, groups)
                        })
                        .collect(),
                    true,
                    false,
                ),
                Err(_) => (Default::default(), false, false),
            }
        }
    };
    let cooling_group_id = match cooling::load_config(host).await {
        Ok(config) => config.cooling_group_id,
        Err(err) => {
            errors.push(format!(
                "读取降智冷却设置失败：{}",
                cooling::error_text(&err)
            ));
            String::new()
        }
    };
    let origins = match cooling::load_origins(host).await {
        Ok(origins) => origins,
        Err(err) => {
            errors.push(format!("读取原分组记录失败：{}", cooling::error_text(&err)));
            Default::default()
        }
    };
    GroupData {
        accounts,
        options,
        cooling_group_id,
        origins,
        available,
        admin_available,
        error: if errors.is_empty() {
            None
        } else {
            Some(errors.join("；"))
        },
    }
}

async fn snapshot(call: TypedCall<ManagementRequest>) -> ApiResult {
    require_empty_body(&call)?;
    let accounts = host_calls::list_accounts(&call.host).await?;
    let keys = host_calls::list_keys(&call.host).await?;
    let group_data = load_group_data(&call.host).await;
    let (saved_settings, settings_error) = match settings::load(&call.host).await {
        Ok(saved) => (saved, None),
        Err(err) => (
            None,
            Some(if err.message.is_empty() {
                "读取已保存设置失败".to_owned()
            } else {
                format!("读取已保存设置失败：{}", err.message)
            }),
        ),
    };
    let active = bank::active_bank(&call.host).await;
    let last_update_check = bank::read_last_check(&call.host).await;
    let runs = runner::list_runs(&call.host).await?;
    json_reply(&SnapshotResponse {
        accounts: accounts
            .into_iter()
            .map(|account| AccountSummary {
                group_ids: group_data
                    .accounts
                    .get(&account.account_id)
                    .map(|groups| groups.iter().map(|g| g.id.clone()).collect())
                    .unwrap_or_default(),
                groups: group_data
                    .accounts
                    .get(&account.account_id)
                    .cloned()
                    .unwrap_or_default(),
                can_restore: group_data
                    .accounts
                    .get(&account.account_id)
                    .is_some_and(|groups| {
                        let ids: Vec<String> = groups.iter().map(|g| g.id.clone()).collect();
                        group_data.origins.can_restore(&account.account_id, &ids)
                    }),
                account_id: account.account_id,
                name: account.name,
                email: account.email,
                plan_type: account.plan_type,
                enabled: account.enabled,
            })
            .collect(),
        keys: keys
            .into_iter()
            .map(|key| KeySummary {
                id: key.id,
                name: key.name,
                enabled: key.enabled,
            })
            .collect(),
        bank: active.info.clone(),
        last_update_check,
        runs,
        settings: saved_settings,
        settings_error,
        groups_available: group_data.available,
        group_options: group_data.options,
        cooling_group_id: group_data.cooling_group_id,
        groups_error: group_data.error,
        cooling_available: group_data.admin_available,
    })
}

async fn save_settings(call: TypedCall<ManagementRequest>) -> ApiResult {
    let request: settings::Settings = decode_json(&call)?;
    request.validate().map_err(ApiError::invalid)?;
    settings::save(&call.host, &request).await?;
    json_reply(&request)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ModelsRequest {
    client_key_id: String,
}

async fn list_models(call: TypedCall<ManagementRequest>) -> ApiResult {
    let request: ModelsRequest = decode_json(&call)?;
    if request.client_key_id.is_empty() || request.client_key_id.len() > 256 {
        return Err(ApiError::invalid("clientKeyId 无效"));
    }
    let result = host_calls::list_models(&call.host, request.client_key_id).await?;
    json_reply(&json!({ "models": result.models }))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BankUpdateCheck {
    current_commit: String,
    embedded_commit: String,
    active_source: String,
    latest_commit: String,
    latest_date: Option<String>,
    latest_message: Option<String>,
    update_available: bool,
    compare_url: String,
}

async fn fetch_latest_upstream_commit(
    host: &gateway_plugin_sdk::client::HostClient,
) -> Result<(String, Option<String>, Option<String>), ApiError> {
    let url = format!(
        "https://api.github.com/repos/{}/commits?path={}&per_page=1",
        bank::UPSTREAM_REPOSITORY,
        bank::UPSTREAM_BANK_PATH
    );
    let (status, value) = host_calls::http_get_json(host, &url).await?;
    if !(200..300).contains(&status) {
        return Err(ApiError::new(
            502,
            "update_check_failed",
            format!("检查更新失败：GitHub 返回 HTTP {status}"),
        ));
    }
    let latest = value
        .as_array()
        .and_then(|items| items.first())
        .ok_or_else(|| ApiError::new(502, "update_check_failed", "上游提交记录为空"))?;
    let latest_commit = latest
        .get("sha")
        .and_then(|sha| sha.as_str())
        .ok_or_else(|| ApiError::new(502, "update_check_failed", "上游提交记录无效"))?
        .to_owned();
    let latest_date = latest
        .pointer("/commit/committer/date")
        .and_then(|date| date.as_str())
        .map(str::to_owned);
    let latest_message = latest
        .pointer("/commit/message")
        .and_then(|message| message.as_str())
        .map(|message| message.lines().next().unwrap_or_default().to_owned());
    Ok((latest_commit, latest_date, latest_message))
}

/// 用户点击后才检查：比较当前生效指纹库来源提交与上游该文件的最新提交。
async fn check_bank_update(call: TypedCall<ManagementRequest>) -> ApiResult {
    require_empty_json(&call)?;
    let active = bank::active_bank(&call.host).await;
    let info = &active.info;
    let (latest_commit, latest_date, latest_message) =
        fetch_latest_upstream_commit(&call.host).await?;

    let existing =
        host_calls::get_state(&call.host, bank::BANK_STATE_NAMESPACE, bank::BANK_CHECK_KEY).await?;
    let checked_at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0);
    let _ = host_calls::put_state(
        &call.host,
        &StatePutRequest {
            namespace: bank::BANK_STATE_NAMESPACE.to_owned(),
            key: bank::BANK_CHECK_KEY.to_owned(),
            value: json!({
                "sourceCommit": info.source_commit,
                "checkedAtMs": checked_at_ms,
                "latestCommit": latest_commit,
            }),
            expected_version: existing.record.map(|record| record.version),
        },
    )
    .await;

    json_reply(&BankUpdateCheck {
        update_available: latest_commit != info.source_commit,
        compare_url: format!(
            "https://github.com/{}/compare/{}...{}",
            bank::UPSTREAM_REPOSITORY,
            info.source_commit,
            latest_commit
        ),
        current_commit: info.source_commit.clone(),
        embedded_commit: info.embedded_commit.clone(),
        active_source: info.active_source.clone(),
        latest_commit,
        latest_date,
        latest_message,
    })
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct UpdateBankRequest {
    commit: Option<String>,
}

/// 下载指定（或最新）上游指纹库，通过 v6_portable 兼容门禁后分片持久化至 host.state。
async fn update_bank(call: TypedCall<ManagementRequest>) -> ApiResult {
    let req: UpdateBankRequest = decode_json(&call)?;
    let target_commit = match req.commit {
        Some(commit) => {
            if !bank::is_valid_commit_sha(&commit) {
                return Err(ApiError::invalid("commit 须为 7–40 位小写十六进制提交哈希"));
            }
            commit
        }
        None => fetch_latest_upstream_commit(&call.host).await?.0,
    };

    let raw_url = format!(
        "https://raw.githubusercontent.com/{}/{}/{}",
        bank::UPSTREAM_REPOSITORY,
        target_commit,
        bank::UPSTREAM_BANK_PATH
    );
    let (status, bytes) = host_calls::http_get_bytes(
        &call.host,
        &raw_url,
        "application/json",
        bank::MAX_BANK_DOWNLOAD_BYTES,
    )
    .await?;
    if !(200..300).contains(&status) {
        return Err(ApiError::new(
            502,
            "bank_download_failed",
            format!("下载指纹库失败：GitHub Raw 返回 HTTP {status}"),
        ));
    }

    let updated = bank::install_override(&call.host, target_commit, &bytes)
        .await
        .map_err(|err| match err {
            bank::BankUpdateError::Incompatible(msg) => ApiError::new(
                422,
                "incompatible_bank",
                format!("指纹库兼容门禁未通过：{msg}"),
            ),
            bank::BankUpdateError::TooLarge(msg) => ApiError::new(413, "bank_too_large", msg),
            bank::BankUpdateError::Host(fault) => ApiError::from(fault),
        })?;
    json_reply(&updated)
}

/// 删除热更新覆盖分片，回滚到内置指纹库。
async fn rollback_bank(call: TypedCall<ManagementRequest>) -> ApiResult {
    require_empty_json(&call)?;
    let restored = bank::rollback_to_embedded(&call.host).await?;
    json_reply(&restored)
}

async fn list_runs(call: TypedCall<ManagementRequest>) -> ApiResult {
    require_empty_body(&call)?;
    let runs = runner::list_runs(&call.host).await?;
    json_reply(&json!({ "runs": runs }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct StartRunRequest {
    account_id: String,
    client_key_id: String,
    model_id: String,
    operating_point: Option<String>,
    rounds: Option<usize>,
    reasoning_effort: Option<String>,
}

async fn start_run(call: TypedCall<ManagementRequest>) -> ApiResult {
    let req: StartRunRequest = decode_json(&call)?;
    if req.account_id.is_empty()
        || req.account_id.len() > 256
        || req.client_key_id.is_empty()
        || req.client_key_id.len() > 256
        || req.model_id.is_empty()
        || req.model_id.len() > 256
    {
        return Err(ApiError::invalid("账号、Key 或模型参数无效"));
    }

    let accounts = host_calls::list_accounts(&call.host).await?;
    let account = accounts
        .into_iter()
        .find(|a| a.account_id == req.account_id)
        .ok_or_else(|| ApiError::invalid("所选账号不存在"))?;
    if !account.enabled {
        return Err(ApiError::invalid("所选账号已停用"));
    }
    let account_label = account
        .email
        .as_deref()
        .map(str::trim)
        .filter(|e| !e.is_empty())
        .unwrap_or(&account.name)
        .to_owned();

    let keys = host_calls::list_keys(&call.host).await?;
    let key = keys
        .into_iter()
        .find(|k| k.id == req.client_key_id)
        .ok_or_else(|| ApiError::invalid("所选 Key 不存在"))?;
    if !key.enabled {
        return Err(ApiError::invalid("所选 Key 已停用"));
    }

    let operating_point = runner::normalize_operating_point(req.operating_point.as_deref());
    let rounds = runner::normalize_rounds(req.rounds).map_err(ApiError::from)?;
    let reasoning_effort = runner::normalize_reasoning_effort(req.reasoning_effort.as_deref())
        .map_err(ApiError::from)?;
    let run = runner::start_run(
        &call.host,
        req.account_id,
        account_label,
        req.client_key_id,
        key.name,
        req.model_id,
        operating_point,
        reasoning_effort,
        rounds,
    )
    .await
    .map_err(ApiError::from)?;
    json_reply(&run)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RunIdRequest {
    run_id: String,
}

fn validate_run_id(run_id: &str) -> Result<(), ApiError> {
    if run_id.is_empty() || run_id.len() > 100 {
        Err(ApiError::invalid("runId 无效"))
    } else {
        Ok(())
    }
}

async fn step_run(call: TypedCall<ManagementRequest>) -> ApiResult {
    let req: RunIdRequest = decode_json(&call)?;
    validate_run_id(&req.run_id)?;
    let run = runner::step_run(&call.host, &req.run_id)
        .await
        .map_err(ApiError::from)?;
    json_reply(&run)
}

async fn pause_run(call: TypedCall<ManagementRequest>) -> ApiResult {
    let req: RunIdRequest = decode_json(&call)?;
    validate_run_id(&req.run_id)?;
    let run = runner::pause_run(&call.host, &req.run_id)
        .await
        .map_err(ApiError::from)?;
    json_reply(&run)
}

async fn resume_run(call: TypedCall<ManagementRequest>) -> ApiResult {
    let req: RunIdRequest = decode_json(&call)?;
    validate_run_id(&req.run_id)?;
    let run = runner::resume_run(&call.host, &req.run_id)
        .await
        .map_err(ApiError::from)?;
    json_reply(&run)
}

async fn stop_run(call: TypedCall<ManagementRequest>) -> ApiResult {
    let req: RunIdRequest = decode_json(&call)?;
    validate_run_id(&req.run_id)?;
    let run = runner::stop_run(&call.host, &req.run_id)
        .await
        .map_err(ApiError::from)?;
    json_reply(&run)
}

async fn delete_run(call: TypedCall<ManagementRequest>) -> ApiResult {
    let req: RunIdRequest = decode_json(&call)?;
    validate_run_id(&req.run_id)?;
    let deleted = runner::delete_run(&call.host, &req.run_id)
        .await
        .map_err(ApiError::from)?;
    json_reply(&json!({ "deleted": deleted }))
}

fn require_empty_body(call: &TypedCall<ManagementRequest>) -> Result<(), ApiError> {
    if call.request.content_type.is_none() && call.payload.is_empty() {
        Ok(())
    } else {
        Err(ApiError::invalid("此接口不接受请求正文"))
    }
}

fn require_empty_json(call: &TypedCall<ManagementRequest>) -> Result<(), ApiError> {
    let value: serde_json::Value = decode_json(call)?;
    if value.as_object().is_some_and(|object| object.is_empty()) {
        Ok(())
    } else {
        Err(ApiError::invalid("此接口需要空 JSON 对象"))
    }
}

fn decode_json<T: for<'de> Deserialize<'de>>(
    call: &TypedCall<ManagementRequest>,
) -> Result<T, ApiError> {
    let is_json = call
        .request
        .content_type
        .as_deref()
        .and_then(|content_type| content_type.split(';').next())
        .is_some_and(|content_type| content_type.trim().eq_ignore_ascii_case(JSON_CONTENT_TYPE));
    if !is_json {
        return Err(ApiError::new(
            400,
            "invalid_content_type",
            "此接口需要 application/json 内容类型",
        ));
    }
    serde_json::from_slice(&call.payload).map_err(|_| ApiError::invalid("请求正文不是有效 JSON"))
}

#[derive(Serialize)]
struct ApiError {
    #[serde(skip)]
    status: u16,
    code: &'static str,
    message: String,
}

impl ApiError {
    fn new(status: u16, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    fn invalid(message: impl Into<String>) -> Self {
        Self::new(400, "invalid_request", message)
    }

    fn into_reply(self) -> Result<TypedReply<ManagementResponse>, PluginFault> {
        encode(self.status, &json!({ "error": self }))
    }
}

impl From<PluginFault> for ApiError {
    fn from(error: PluginFault) -> Self {
        if error.code == ErrorCode::Conflict {
            Self::new(409, "conflict", "记录已更新，请重新加载后再试")
        } else {
            let detail = if error.message.is_empty() {
                format!("宿主操作未完成（{:?}）", error.code)
            } else {
                format!("宿主操作未完成：{}", error.message)
            };
            Self::new(502, "host_callback", detail)
        }
    }
}

impl From<runner::RunError> for ApiError {
    fn from(error: runner::RunError) -> Self {
        match error {
            runner::RunError::NotFound(msg) => Self::new(404, "not_found", msg),
            runner::RunError::Conflict(msg) => Self::new(409, "conflict", msg),
            runner::RunError::Invalid(msg) => Self::invalid(msg),
            runner::RunError::Host(fault) => Self::from(fault),
        }
    }
}

fn json_reply(body: &impl Serialize) -> ApiResult {
    encode(200, body).map_err(|_| ApiError::new(500, "encoding", "管理接口响应编码失败"))
}

fn encode(
    status: u16,
    body: &impl Serialize,
) -> Result<TypedReply<ManagementResponse>, PluginFault> {
    let payload = serde_json::to_vec(body)
        .map_err(|_| PluginFault::new(ErrorCode::Fault, "管理接口响应编码失败"))?;
    Ok(TypedReply::new(ManagementResponse {
        headers: Vec::new(),
        status,
        content_type: JSON_CONTENT_TYPE.to_owned(),
    })
    .with_payload(payload))
}
