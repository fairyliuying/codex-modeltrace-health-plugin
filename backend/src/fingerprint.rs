//! ModelTrace v6 指纹归因算法的 Rust 移植。
//!
//! 上游算法为 MIT 许可证（见 `vendor/modeltrace/LICENSE`），移植依据为
//! 上游 `fingerprint.py` 与 `v6_portable.py` 公开源码。只移植归因路径：
//! 数字解析、特征提取、指纹库张量解码与 Absolute-Dominance v6 打分；
//! 不含录入/建库与题目生成。内置指纹库固定为 v6 统一库，
//! 上游单模型 fallback 路径不移植（库中恒有 v6_portable 时不触发）。
//!
//! 与上游 Python 实现的对照测试见 `backend/tests/parity.rs`。

// 数值移植代码以下标循环对齐 numpy 语义，相关 clippy 风格建议不适用。
#[allow(
    clippy::needless_range_loop,
    clippy::type_complexity,
    clippy::chunks_exact_to_as_chunks,
    clippy::manual_memcpy,
    clippy::useless_vec
)]
pub(crate) mod decode;
#[allow(
    clippy::needless_range_loop,
    clippy::type_complexity,
    clippy::manual_memcpy,
    clippy::useless_vec
)]
pub(crate) mod features_a;
#[allow(
    clippy::needless_range_loop,
    clippy::type_complexity,
    clippy::manual_memcpy,
    clippy::useless_vec
)]
pub(crate) mod features_b;
pub(crate) mod helpers;
#[allow(
    clippy::needless_range_loop,
    clippy::type_complexity,
    clippy::manual_memcpy,
    clippy::useless_vec
)]
pub(crate) mod score;
#[allow(
    clippy::needless_range_loop,
    clippy::type_complexity,
    clippy::manual_memcpy,
    clippy::useless_vec
)]
pub(crate) mod tables;

use decode::{try_decode_portable_bank, DecodedBank};
use serde::{Deserialize, Serialize};
use std::sync::OnceLock;
use tables::{DIMENSION, VALUE_MAX, VALUE_MIN};

const ALPHA: f64 = 0.5;

/// 运营档位阈值（上游 OPERATING_POINTS）。
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thresholds {
    pub tau_abs: f64,
    pub dom_rival: f64,
    pub dom_u: f64,
}

fn resolve_thresholds(operating_point: &str) -> (&'static str, Thresholds) {
    match operating_point {
        "relaxed" => (
            "relaxed",
            Thresholds {
                tau_abs: 0.40,
                dom_rival: 1.80,
                dom_u: 1.20,
            },
        ),
        "strict" => (
            "strict",
            Thresholds {
                tau_abs: 0.60,
                dom_rival: 3.50,
                dom_u: 2.00,
            },
        ),
        _ => (
            "default",
            Thresholds {
                tau_abs: 0.46,
                dom_rival: 1.65,
                dom_u: 1.40,
            },
        ),
    }
}

/// 从模型回复中提取指纹数字（上游 parse_numbers 语义）。
///
/// 按数字串扫描：相邻数字串之间的分隔符若含字母，则切分为新的 run；
/// 只保留 1..=355 的值；返回最长的 run（并列取最先出现者）。
/// 数字按 ASCII 数字识别（模型回复的实际形态；上游正则为 Unicode \d）。
pub fn parse_numbers(text: &str) -> Vec<u32> {
    let mut runs: Vec<Vec<u32>> = Vec::new();
    let mut current: Vec<u32> = Vec::new();
    let mut separator_has_alpha = false;
    let mut chars = text.chars().peekable();
    let mut first_match = true;
    while let Some(ch) = chars.next() {
        if ch.is_ascii_digit() {
            let mut value: u64 = ch.to_digit(10).unwrap_or(0) as u64;
            while let Some(&next) = chars.peek() {
                if next.is_ascii_digit() {
                    value = value
                        .saturating_mul(10)
                        .saturating_add(next.to_digit(10).unwrap_or(0) as u64);
                    chars.next();
                } else {
                    break;
                }
            }
            if !first_match && !current.is_empty() && separator_has_alpha {
                runs.push(std::mem::take(&mut current));
            }
            first_match = false;
            separator_has_alpha = false;
            if (VALUE_MIN as u64..=VALUE_MAX as u64).contains(&value) {
                current.push(value as u32);
            }
        } else if ch.is_alphabetic() {
            separator_has_alpha = true;
        }
    }
    if !current.is_empty() {
        runs.push(current);
    }
    // Python max(runs, key=len) 并列取最先出现者
    let mut best: Vec<u32> = Vec::new();
    for run in runs {
        if run.len() > best.len() {
            best = run;
        }
    }
    best
}

/// 计数向量（长度 355，下标为 value-1）。范围外的值忽略。
pub fn count_numbers(numbers: &[u32]) -> Vec<u64> {
    let mut counts = vec![0u64; DIMENSION];
    for &n in numbers {
        if (VALUE_MIN..=VALUE_MAX).contains(&n) {
            counts[(n - VALUE_MIN) as usize] += 1;
        }
    }
    counts
}

/// Jensen-Shannon 相似度（上游 js_similarity，右分布做 alpha 平滑）。
pub fn js_similarity(left: &[u64], right: &[u64]) -> f64 {
    let left_total: u64 = left.iter().sum();
    let right_total = right.iter().sum::<u64>() as f64 + ALPHA * DIMENSION as f64;
    let p: Vec<f64> = left.iter().map(|&v| v as f64 / left_total as f64).collect();
    let q: Vec<f64> = right
        .iter()
        .map(|&v| (v as f64 + ALPHA) / right_total)
        .collect();
    let midpoint: Vec<f64> = p.iter().zip(q.iter()).map(|(a, b)| (a + b) / 2.0).collect();
    fn divergence(values: &[f64], middle: &[f64]) -> f64 {
        values
            .iter()
            .zip(middle.iter())
            .filter(|(v, _)| **v != 0.0)
            .map(|(v, t)| v * (v / t).ln())
            .sum()
    }
    let js = (divergence(&p, &midpoint) + divergence(&q, &midpoint)) / 2.0;
    1.0 - (js.max(0.0) / std::f64::consts::LN_2).sqrt()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CandidateResult {
    pub model_id: String,
    pub display_name: String,
    pub family: String,
    pub family_name: String,
    /// 联合后验概率（含未知来源 U 的竞争）。
    pub probability: f64,
    /// 库内条件概率。
    pub in_library_probability: f64,
    /// 家族内条件概率。
    pub conditional_probability: f64,
    pub score: f64,
    pub profile_similarity: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Diagnostic {
    pub index: usize,
    pub parsed_numbers: usize,
    pub minimum_numbers: usize,
    pub accepted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DecisionChecks {
    pub tau_abs: bool,
    pub dom_rival: bool,
    pub dom_u: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FamilyProbability {
    pub family: String,
    pub display_name: String,
    pub probability: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Calibration {
    pub queries: String,
    pub beta: f64,
    pub cv_accuracy: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Analysis {
    pub prediction: String,
    pub prediction_name: String,
    pub probability: f64,
    pub in_library_probability: f64,
    /// "accept" 或 "reject"。
    pub decision: String,
    pub accepted_model: Option<String>,
    pub accepted_model_name: String,
    pub reject_reason: Option<String>,
    pub reject_reason_zh: Option<String>,
    pub unknown_probability: f64,
    pub known_total_probability: f64,
    pub runner_up_candidate: Option<String>,
    pub runner_up_probability: f64,
    pub rival_dominance_ratio: f64,
    pub unknown_dominance_ratio: f64,
    pub decision_checks: DecisionChecks,
    pub operating_point: String,
    pub thresholds: Thresholds,
    pub used_outputs: usize,
    /// 全部候选，按 probability 降序。
    pub results: Vec<CandidateResult>,
    pub diagnostics: Vec<Diagnostic>,
    pub family_prediction: String,
    pub family_prediction_name: String,
    pub family_probability: f64,
    pub family_probabilities: Vec<FamilyProbability>,
    pub calibration: Calibration,
    pub method: String,
}

struct ModelMeta {
    id: String,
    display_name: String,
    family: String,
    family_name: String,
    counts: Vec<u64>,
}

/// 已通过 v6_portable 兼容门禁并完成张量解码的指纹库。
pub struct LoadedBank {
    decoded: DecodedBank,
    models: Vec<ModelMeta>,
    calibration: Vec<(String, f64, Option<f64>)>,
}

/// 解析并校验指纹库 JSON（v6_portable 解码兼容门禁）。
///
/// 校验项：JSON 语法、v6_portable 张量安全解码、候选模型与 present_sources 一致、
/// counts 维度为 355，以及一次合成样本冒烟打分确认输出概率有限。
pub fn parse_and_validate_bank(json_str: &str) -> Result<LoadedBank, String> {
    let raw: serde_json::Value =
        serde_json::from_str(json_str).map_err(|e| format!("指纹库 JSON 解析失败：{e}"))?;
    let portable = raw
        .get("v6_portable")
        .ok_or_else(|| "指纹库缺少 v6_portable 字段，与当前插件 v6 算法不兼容".to_owned())?;
    let decoded = try_decode_portable_bank(portable)?;

    let models_arr = raw
        .get("models")
        .and_then(serde_json::Value::as_array)
        .filter(|arr| !arr.is_empty())
        .ok_or_else(|| "指纹库缺少非空 models 列表".to_owned())?;

    let mut models = Vec::with_capacity(models_arr.len());
    for (idx, m) in models_arr.iter().enumerate() {
        let id = m
            .get("id")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| format!("models[{idx}] 缺少 id"))?
            .to_owned();
        if !decoded.present_sources.iter().any(|s| s == &id) {
            return Err(format!("models[{idx}] ({id}) 未出现在 v6_portable.present_sources 中"));
        }
        let display_name = m
            .get("display_name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or(&id)
            .to_owned();
        let family = m
            .get("family")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("models")
            .to_owned();
        let family_name = m
            .get("family_name")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let counts: Vec<u64> = m
            .get("counts")
            .and_then(serde_json::Value::as_array)
            .map(|cs| cs.iter().map(|c| c.as_u64().unwrap_or(0)).collect())
            .unwrap_or_default();
        if counts.len() != DIMENSION {
            return Err(format!(
                "models[{idx}] ({id}) counts 维度为 {}，期望 {DIMENSION}",
                counts.len()
            ));
        }
        models.push(ModelMeta {
            id,
            display_name,
            family,
            family_name,
            counts,
        });
    }

    let calibration = raw
        .get("calibration")
        .and_then(serde_json::Value::as_object)
        .map(|obj| {
            obj.iter()
                .map(|(k, v)| {
                    (
                        k.clone(),
                        v["beta"].as_f64().unwrap_or(1.0),
                        v["cv_accuracy"].as_f64(),
                    )
                })
                .collect()
        })
        .unwrap_or_default();

    // 合成样本冒烟打分：确认新库在当前 v6 打分器下输出有限概率。
    let smoke_seq: Vec<u32> = (0..120).map(|i| ((i * 7 + 3) % 355 + 1) as u32).collect();
    let smoke = score::score_v6_portable_packet(&[smoke_seq], &decoded, 0.46, 1.65, 1.40)
        .map_err(|e| format!("v6_portable 兼容门禁打分失败：{e}"))?;
    if !smoke.unknown_probability.is_finite()
        || smoke.known_probabilities.iter().any(|p| !p.is_finite())
        || smoke.known_probabilities.len() != decoded.m
    {
        return Err("v6_portable 兼容门禁输出非法数值（NaN/Inf 或维度不匹配）".to_owned());
    }

    Ok(LoadedBank {
        decoded,
        models,
        calibration,
    })
}

/// 内置指纹库解码缓存。
pub fn embedded_loaded_bank() -> &'static LoadedBank {
    static BANK: OnceLock<LoadedBank> = OnceLock::new();
    BANK.get_or_init(|| {
        parse_and_validate_bank(crate::bank::bank_json()).expect("内置指纹库应通过 v6_portable 校验")
    })
}

fn family_display_name(family: &str) -> &str {
    match family {
        "gpt" => "GPT",
        "claude" => "Claude",
        other => other,
    }
}

fn analyze_valid(
    valid: Vec<Vec<u32>>,
    diagnostics: Vec<Diagnostic>,
    operating_point: &str,
    bank: &LoadedBank,
) -> Result<Analysis, String> {
    if valid.is_empty() {
        return Err("没有可用回答：请粘贴完整数字序列；拒答或严重截断的回答不会计入。".to_owned());
    }
    let (op_id, thresholds) = resolve_thresholds(operating_point);

    let mut pooled_counts = vec![0u64; DIMENSION];
    for numbers in &valid {
        for (i, c) in count_numbers(numbers).iter().enumerate() {
            pooled_counts[i] += c;
        }
    }
    let calibration_key = valid.len().min(3).to_string();
    let (beta, cv_accuracy) = bank
        .calibration
        .iter()
        .find(|(k, _, _)| *k == calibration_key)
        .map(|(_, beta, cv)| (*beta, *cv))
        .unwrap_or((1.0, None));

    let v6 = score::score_v6_portable_packet(
        &valid,
        &bank.decoded,
        thresholds.tau_abs,
        thresholds.dom_rival,
        thresholds.dom_u,
    )?;
    let src_index = |model_id: &str| {
        bank.decoded
            .present_sources
            .iter()
            .position(|s| s == model_id)
            .unwrap_or(0)
    };

    // 家族顺序与名称（按库中模型首次出现顺序）
    let mut family_order: Vec<String> = Vec::new();
    for model in &bank.models {
        if !family_order.contains(&model.family) {
            family_order.push(model.family.clone());
        }
    }
    let family_name_of = |family: &str| -> String {
        bank.models
            .iter()
            .find(|m| m.family == family && !m.family_name.is_empty())
            .map(|m| m.family_name.clone())
            .unwrap_or_else(|| family_display_name(family).to_owned())
    };

    let mut results: Vec<CandidateResult> = bank
        .models
        .iter()
        .map(|model| {
            let idx = src_index(&model.id);
            CandidateResult {
                model_id: model.id.clone(),
                display_name: model.display_name.clone(),
                family: model.family.clone(),
                family_name: family_name_of(&model.family),
                probability: v6.known_probabilities[idx],
                in_library_probability: v6.conditional_probabilities[idx],
                conditional_probability: 0.0,
                score: v6.raw_scores[idx],
                profile_similarity: js_similarity(&pooled_counts, &model.counts),
            }
        })
        .collect();
    // 上游按 (probability, in_library_probability) 降序稳定排序
    results.sort_by(|a, b| {
        b.probability
            .partial_cmp(&a.probability)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| {
                b.in_library_probability
                    .partial_cmp(&a.in_library_probability)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
    });

    // 家族概率：按排序后 results 的顺序求和（与上游一致）
    let family_probabilities: Vec<FamilyProbability> = family_order
        .iter()
        .map(|family| FamilyProbability {
            family: family.clone(),
            display_name: family_name_of(family),
            probability: results
                .iter()
                .filter(|r| &r.family == family)
                .map(|r| r.probability)
                .sum(),
        })
        .collect();
    for item in results.iter_mut() {
        let fam_prob = family_probabilities
            .iter()
            .find(|f| f.family == item.family)
            .map(|f| f.probability)
            .unwrap_or(0.0);
        item.conditional_probability = if fam_prob > 0.0 {
            item.probability / fam_prob
        } else {
            0.0
        };
    }
    let winning = family_probabilities
        .iter()
        .fold(None::<&FamilyProbability>, |best, fam| match best {
            Some(b) if b.probability >= fam.probability => Some(b),
            _ => Some(fam),
        })
        .expect("指纹库至少含一个家族");

    let accepted_id = v6.decision.predicted_source.clone();
    let accepted_name = match &accepted_id {
        Some(id) => bank
            .models
            .iter()
            .find(|m| &m.id == id)
            .map(|m| m.display_name.clone())
            .unwrap_or_default(),
        None => "拒绝归因（未达显著优势阈值）".to_owned(),
    };
    let p_u = v6.unknown_probability;

    Ok(Analysis {
        prediction: results[0].model_id.clone(),
        prediction_name: results[0].display_name.clone(),
        probability: results[0].probability,
        in_library_probability: results[0].in_library_probability,
        decision: v6.decision.decision.clone(),
        accepted_model: accepted_id,
        accepted_model_name: accepted_name,
        reject_reason: v6.decision.reject_reason.clone(),
        reject_reason_zh: v6.decision.reject_reason_zh.clone(),
        unknown_probability: p_u,
        known_total_probability: 1.0 - p_u,
        runner_up_candidate: v6.decision.runner_up_candidate.clone(),
        runner_up_probability: v6.decision.runner_up_probability,
        rival_dominance_ratio: v6.decision.rival_dominance_ratio,
        unknown_dominance_ratio: v6.decision.unknown_dominance_ratio,
        decision_checks: DecisionChecks {
            tau_abs: v6.decision.check_tau_abs,
            dom_rival: v6.decision.check_dom_rival,
            dom_u: v6.decision.check_dom_u,
        },
        operating_point: op_id.to_owned(),
        thresholds,
        used_outputs: valid.len(),
        family_prediction: winning.family.clone(),
        family_prediction_name: winning.display_name.clone(),
        family_probability: winning.probability,
        family_probabilities,
        results,
        diagnostics,
        calibration: Calibration {
            queries: calibration_key,
            beta,
            cv_accuracy,
        },
        method: "Absolute-Dominance v6（多视角去混杂 + 绝对概率显著优势拒绝）".to_owned(),
    })
}

/// 对多轮文本回答做指纹归因（上游 analyze_global_outputs，默认档位）。
///
/// `outputs` 为 (回答文本, 期望数字个数) 列表；期望个数为 0 表示未知。
/// 无可用回答时返回 Err（对应上游 ValueError）。
pub fn analyze_outputs(outputs: &[(String, usize)]) -> Result<Analysis, String> {
    analyze_outputs_with(outputs, "default")
}

/// 同 [`analyze_outputs`]，可指定运营档位（relaxed/default/strict）。
pub fn analyze_outputs_with(
    outputs: &[(String, usize)],
    operating_point: &str,
) -> Result<Analysis, String> {
    analyze_outputs_with_bank(outputs, operating_point, embedded_loaded_bank())
}

/// 使用指定已解码指纹库对多轮文本回答做归因。
pub fn analyze_outputs_with_bank(
    outputs: &[(String, usize)],
    operating_point: &str,
    bank: &LoadedBank,
) -> Result<Analysis, String> {
    let mut valid = Vec::new();
    let mut diagnostics = Vec::new();
    for (index, (text, expected)) in outputs.iter().enumerate() {
        let numbers = parse_numbers(text);
        let minimum = if *expected > 0 {
            80.max((*expected as f64 * 0.55).ceil() as usize)
        } else {
            80
        };
        let accepted = numbers.len() >= minimum;
        diagnostics.push(Diagnostic {
            index,
            parsed_numbers: numbers.len(),
            minimum_numbers: minimum,
            accepted,
        });
        if accepted {
            valid.push(numbers);
        }
    }
    analyze_valid(valid, diagnostics, operating_point, bank)
}

/// 对已解析的数字序列做指纹归因（期望个数取序列长度）。
pub fn analyze_sequences(sequences: &[Vec<u32>]) -> Result<Analysis, String> {
    analyze_sequences_with_bank(sequences, "default", embedded_loaded_bank())
}

/// 使用指定已解码指纹库对已解析数字序列做归因。
pub fn analyze_sequences_with_bank(
    sequences: &[Vec<u32>],
    operating_point: &str,
    bank: &LoadedBank,
) -> Result<Analysis, String> {
    let mut valid = Vec::new();
    let mut diagnostics = Vec::new();
    for (index, seq) in sequences.iter().enumerate() {
        let numbers: Vec<u32> = seq
            .iter()
            .copied()
            .filter(|&v| (VALUE_MIN..=VALUE_MAX).contains(&v))
            .collect();
        let minimum = 80.max((seq.len() as f64 * 0.55).ceil() as usize);
        let accepted = numbers.len() >= minimum;
        diagnostics.push(Diagnostic {
            index,
            parsed_numbers: numbers.len(),
            minimum_numbers: minimum,
            accepted,
        });
        if accepted {
            valid.push(numbers);
        }
    }
    analyze_valid(valid, diagnostics, operating_point, bank)
}

#[cfg(test)]
mod tests {
    use super::parse_numbers;

    #[test]
    fn parse_runs_and_longest() {
        assert_eq!(parse_numbers("12, 355, 356, 0, 7"), vec![12, 355, 7]);
        assert_eq!(parse_numbers("a1b22c333"), vec![1]);
        assert_eq!(parse_numbers("1 2 3 abc 10 20 30 40"), vec![10, 20, 30, 40]);
        assert!(parse_numbers("没有数字").is_empty());
    }
}
