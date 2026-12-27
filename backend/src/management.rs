//! 管理页面后端：快照、模型列表、指纹库信息与手动检查更新。
//!
//! 检测执行（发题与归因）在算法移植完成后接入 `api/runs/*` 路由；
//! 骨架阶段明确返回未实现，不给出伪造结果。

use crate::{bank, host_calls};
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
const BANK_STATE_NAMESPACE: &str = "bank";
const BANK_STATE_KEY: &str = "update-check";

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
            get("api/bank"),
            post("api/bank/check-update"),
            post("api/bank/update"),
            post("api/runs/start"),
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
        ("POST", "api/models") => list_models(call).await,
        ("GET", "api/bank") => {
            require_empty_body(&call)?;
            json_reply(&bank::embedded_info())
        }
        ("POST", "api/bank/check-update") => check_bank_update(call).await,
        ("POST", "api/bank/update") => Err(ApiError::new(
            501,
            "not_implemented",
            "指纹库下载替换尚未实现；当前请随插件升级更新指纹库",
        )),
        ("POST", "api/runs/start") => Err(ApiError::new(
            501,
            "not_implemented",
            "检测执行尚未实现（骨架阶段）",
        )),
        _ => Err(ApiError::new(404, "not_found", "未找到插件管理接口")),
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct SnapshotResponse {
    accounts: Vec<AccountSummary>,
    keys: Vec<KeySummary>,
    bank: bank::BankInfo,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AccountSummary {
    account_id: String,
    name: String,
    email: Option<String>,
    plan_type: Option<String>,
    enabled: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct KeySummary {
    id: String,
    name: String,
    enabled: bool,
}

async fn snapshot(call: TypedCall<ManagementRequest>) -> ApiResult {
    require_empty_body(&call)?;
    let accounts = host_calls::list_accounts(&call.host).await?;
    let keys = host_calls::list_keys(&call.host).await?;
    json_reply(&SnapshotResponse {
        accounts: accounts
            .accounts
            .into_iter()
            .map(|account| AccountSummary {
                account_id: account.account_id,
                name: account.name,
                email: account.email,
                plan_type: account.plan_type,
                enabled: account.enabled,
            })
            .collect(),
        keys: keys
            .keys
            .into_iter()
            .map(|key| KeySummary {
                id: key.id,
                name: key.name,
                enabled: key.enabled,
            })
            .collect(),
        bank: bank::embedded_info(),
    })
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
    latest_commit: String,
    latest_date: Option<String>,
    latest_message: Option<String>,
    update_available: bool,
    compare_url: String,
}

/// 用户点击后才检查：比较内置指纹库来源提交与上游该文件的最新提交。
async fn check_bank_update(call: TypedCall<ManagementRequest>) -> ApiResult {
    require_empty_json(&call)?;
    let info = bank::embedded_info();
    let url = format!(
        "https://api.github.com/repos/{}/commits?path={}&per_page=1",
        bank::UPSTREAM_REPOSITORY,
        bank::UPSTREAM_BANK_PATH
    );
    let (status, value) = host_calls::http_get_json(&call.host, &url).await?;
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

    // 记录本次检查结果，便于页面重开时展示上次检查时间。
    let existing = host_calls::get_state(&call.host, BANK_STATE_NAMESPACE, BANK_STATE_KEY).await?;
    let checked_at_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0);
    let _ = host_calls::put_state(
        &call.host,
        &StatePutRequest {
            namespace: BANK_STATE_NAMESPACE.to_owned(),
            key: BANK_STATE_KEY.to_owned(),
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
        current_commit: info.source_commit,
        latest_commit,
        latest_date,
        latest_message,
    })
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
            Self::new(502, "host_callback", "宿主操作未完成")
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
