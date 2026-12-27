//! 内置指纹库的元信息。
//!
//! 指纹库快照随插件打包（`vendor/modeltrace/data/unified_bank.json`），
//! 来源提交记录在 `vendor/modeltrace/SOURCE.json`。页面手动检查更新时，
//! 后端拿来源提交与上游该文件的最新提交比较；算法不随库更新。

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

const BANK_JSON: &str = include_str!("../../vendor/modeltrace/data/unified_bank.json");
const SOURCE_JSON: &str = include_str!("../../vendor/modeltrace/SOURCE.json");

/// 内置指纹库原始 JSON（归因算法解码 v6_portable 张量时使用）。
pub(crate) fn bank_json() -> &'static str {
    BANK_JSON
}

/// 上游仓库与指纹库文件路径，检查更新时使用。
pub(crate) const UPSTREAM_REPOSITORY: &str = "xqy2006/ModelTrace";
pub(crate) const UPSTREAM_BANK_PATH: &str = "data/unified_bank.json";

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BankInfo {
    pub schema: String,
    pub built_at: String,
    pub method_name: String,
    pub model_count: usize,
    pub models: Vec<BankModel>,
    pub source_repository: String,
    pub source_commit: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct BankModel {
    pub id: String,
    pub display_name: String,
    pub family: String,
}

#[derive(Deserialize)]
struct RawBank {
    schema: String,
    built_at: String,
    method: RawMethod,
    models: Vec<RawModel>,
}

#[derive(Deserialize)]
struct RawMethod {
    name: String,
}

#[derive(Deserialize)]
struct RawModel {
    id: String,
    display_name: String,
    family: String,
}

#[derive(Deserialize)]
struct RawSource {
    repository: String,
    commit: String,
}

/// 解析内置指纹库元信息（进程内缓存）。
///
/// 内置文件随包分发并在构建期校验，解析失败属于打包错误。
pub(crate) fn embedded_info() -> BankInfo {
    static CACHE: OnceLock<BankInfo> = OnceLock::new();
    CACHE
        .get_or_init(|| {
            let bank: RawBank =
                serde_json::from_str(BANK_JSON).expect("内置指纹库 JSON 应可解析");
            let source: RawSource =
                serde_json::from_str(SOURCE_JSON).expect("指纹库来源记录应可解析");
            BankInfo {
                schema: bank.schema,
                built_at: bank.built_at,
                method_name: bank.method.name,
                model_count: bank.models.len(),
                models: bank
                    .models
                    .into_iter()
                    .map(|model| BankModel {
                        id: model.id,
                        display_name: model.display_name,
                        family: model.family,
                    })
                    .collect(),
                source_repository: source.repository,
                source_commit: source.commit,
            }
        })
        .clone()
}
