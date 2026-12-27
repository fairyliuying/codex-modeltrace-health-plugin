//! 宿主回调的薄封装：账号、Key、模型、状态与受管 HTTP。
//!
//! 插件不读取原始凭据；发题时只传账号 ID 与 Key ID，由宿主执行。

use gateway_plugin_sdk::{
    call::host::{
        AuthListRequest, AuthListResult, HttpRequest, KeyListRequest, KeyListResult,
        ModelListRequest, ModelListResult, StateGetRequest, StateGetResult, StatePutRequest,
        StatePutResult,
    },
    client::{HostClient, SessionError},
    ErrorCode, PluginFault,
};
use serde::{de::DeserializeOwned, Serialize};

const MAXIMUM_HTTP_BYTES: usize = 256 * 1024;

pub(crate) async fn list_accounts(host: &HostClient) -> Result<AuthListResult, PluginFault> {
    metadata(
        host,
        "host.auth.list",
        &AuthListRequest {
            provider_id: Some("openai".to_owned()),
            cursor: None,
            limit: 100,
        },
    )
    .await
}

pub(crate) async fn list_keys(host: &HostClient) -> Result<KeyListResult, PluginFault> {
    metadata(
        host,
        "host.keys.list",
        &KeyListRequest {
            cursor: None,
            limit: 100,
        },
    )
    .await
}

pub(crate) async fn list_models(
    host: &HostClient,
    client_key_id: String,
) -> Result<ModelListResult, PluginFault> {
    metadata(
        host,
        "host.models.list",
        &ModelListRequest {
            client_key_id,
            protocol: "openai".to_owned(),
            client_version: "modeltrace-health/0.1.0".to_owned(),
        },
    )
    .await
}

pub(crate) async fn get_state(
    host: &HostClient,
    namespace: &str,
    key: &str,
) -> Result<StateGetResult, PluginFault> {
    metadata(
        host,
        "host.state.get",
        &StateGetRequest {
            namespace: namespace.to_owned(),
            key: key.to_owned(),
        },
    )
    .await
}

pub(crate) async fn put_state(
    host: &HostClient,
    request: &StatePutRequest,
) -> Result<StatePutResult, PluginFault> {
    metadata(host, "host.state.put", request).await
}

/// 经宿主受管 HTTP 读取一个 JSON 文档（检查指纹库更新用）。
///
/// 返回 HTTP 状态与解析后的 JSON；非 2xx 时 JSON 为 `Null`。
pub(crate) async fn http_get_json(
    host: &HostClient,
    url: &str,
) -> Result<(u16, serde_json::Value), PluginFault> {
    let response = host
        .http(
            HttpRequest {
                method: "GET".to_owned(),
                url: url.to_owned(),
                headers: vec![
                    ("accept".to_owned(), "application/json".into()),
                    ("user-agent".to_owned(), "modeltrace-health/0.1.0".into()),
                ],
            },
            Vec::new(),
        )
        .await?;
    let status = response.status;
    let mut stream = response.body;
    let mut body = Vec::new();
    while let Some(chunk) = stream.read().await? {
        body.extend_from_slice(&chunk);
        if body.len() > MAXIMUM_HTTP_BYTES {
            let _ = stream.close().await;
            return Err(PluginFault::new(
                ErrorCode::Fault,
                "远程响应超过大小限制",
            ));
        }
    }
    if !(200..300).contains(&status) {
        return Ok((status, serde_json::Value::Null));
    }
    let value = serde_json::from_slice(&body)
        .map_err(|_| PluginFault::new(ErrorCode::Fault, "远程响应不是有效 JSON"))?;
    Ok((status, value))
}

async fn metadata<I, O>(host: &HostClient, method: &str, input: &I) -> Result<O, PluginFault>
where
    I: Serialize,
    O: DeserializeOwned,
{
    let reply = host
        .call(
            method,
            serde_json::to_value(input).map_err(|_| invalid_callback())?,
            Vec::new(),
        )
        .await
        .map_err(SessionError::into_plugin_fault)?;
    serde_json::from_value(reply.result).map_err(|_| invalid_callback())
}

fn invalid_callback() -> PluginFault {
    PluginFault::new(ErrorCode::Fault, "宿主回调返回了无效响应")
}
