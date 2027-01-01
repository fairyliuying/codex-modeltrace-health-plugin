//! 宿主回调的薄封装：账号、Key、模型执行流、状态与受管 HTTP。
//!
//! 插件不读取原始凭据；发题时只传账号 ID 与 Key ID，由宿主执行。
//!
//! 协议约定：
//! - `host.auth.list` / `host.auth.get_runtime` 走二进制 JSON 载荷（`params = {}`）。
//! - `host.keys.list` 通过 SDK `HostClient::list_keys` 调用。
//! - `host.models.list` / `host.state.*` 走控制参数 `params`（`payload = []`）。

use gateway_plugin_sdk::{
    call::{
        host::{
            AuthListRequest, AuthListResult, AuthRuntimeAccount, ClientKey, HttpRequest,
            KeyListRequest, ModelEventBatch, ModelExecuteRequest, ModelListRequest,
            ModelListResult, ModelStreamCloseRequest, ModelStreamReadRequest,
            ModelStreamReadResult, ModelStreamResult, StateDeleteRequest, StateDeleteResult,
            StateGetRequest, StateGetResult, StatePutRequest, StatePutResult, AUTH_LIST,
            MODEL_EXECUTE_STREAM, MODEL_STREAM_CLOSE, MODEL_STREAM_READ,
        },
        model::{CanonicalEvent, WirePayload, MAX_EXECUTION_PAYLOAD_BYTES},
    },
    client::{HostClient, SessionError},
    ErrorCode, PluginFault,
};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::json;
use std::collections::BTreeSet;

const MAXIMUM_JSON_HTTP_BYTES: usize = 256 * 1024;
const INITIAL_STREAM_READ_BYTES: u32 = 256 * 1024;
const MAX_HTTP_REDIRECTS: usize = 3;
const MAX_LIST_PAGES: usize = 100;
const CLIENT_VERSION: &str = concat!("modeltrace-health/", env!("CARGO_PKG_VERSION"));

/// 分页读取宿主 OpenAI 账号（走二进制 JSON 载荷协议）。
pub(crate) async fn list_accounts(host: &HostClient) -> Result<Vec<AuthRuntimeAccount>, PluginFault> {
    let mut cursor = None;
    let mut seen = BTreeSet::new();
    let mut accounts = Vec::new();
    loop {
        let page: AuthListResult = payload_call(
            host,
            AUTH_LIST,
            &AuthListRequest {
                provider_id: Some("openai".to_owned()),
                cursor,
                limit: 100,
            },
        )
        .await?;
        accounts.extend(
            page.accounts
                .into_iter()
                .filter(|a| a.provider_id == "openai"),
        );
        cursor = page.next_cursor;
        let Some(next) = &cursor else {
            return Ok(accounts);
        };
        if !seen.insert(next.clone()) || seen.len() > MAX_LIST_PAGES {
            return Err(PluginFault::new(
                ErrorCode::Fault,
                "host.auth.list 分页游标重复或超过上限",
            ));
        }
    }
}

/// 读取账号所属分组 ID。宿主只返回分组 ID，不返回分组显示名称。
pub(crate) async fn list_account_groups(
    host: &HostClient,
) -> Result<std::collections::HashMap<String, Vec<String>>, PluginFault> {
    use gateway_plugin_sdk::call::data::{AccountFactsPage, AccountFactsQuery, ACCOUNTS_LIST};
    let mut cursor = None;
    let mut seen = BTreeSet::new();
    let mut groups = std::collections::HashMap::new();
    loop {
        let page: AccountFactsPage = payload_call(
            host,
            ACCOUNTS_LIST,
            &AccountFactsQuery {
                provider_id: Some("openai".to_owned()),
                cursor,
                limit: 100,
            },
        )
        .await?;
        for account in page.accounts {
            let mut ids = Vec::new();
            for id in account.group_ids {
                if !id.trim().is_empty() && !ids.contains(&id) {
                    ids.push(id);
                }
            }
            groups.insert(account.account_id, ids);
        }
        cursor = page.next_cursor;
        let Some(next) = &cursor else {
            return Ok(groups);
        };
        if !seen.insert(next.clone()) || seen.len() > MAX_LIST_PAGES {
            return Err(PluginFault::new(
                ErrorCode::Fault,
                "host.data.accounts.list 分页游标重复或超过上限",
            ));
        }
    }
}

/// 分页读取宿主 Key 列表（使用 SDK 内置 `HostClient::list_keys`）。
pub(crate) async fn list_keys(host: &HostClient) -> Result<Vec<ClientKey>, PluginFault> {
    let mut cursor = None;
    let mut seen = BTreeSet::new();
    let mut keys = Vec::new();
    loop {
        let page = host
            .list_keys(KeyListRequest { cursor, limit: 100 })
            .await
            .map_err(|err| wrap_fault("host.keys.list", err))?;
        keys.extend(page.keys);
        cursor = page.next_cursor;
        let Some(next) = &cursor else {
            return Ok(keys);
        };
        if !seen.insert(next.clone()) || seen.len() > MAX_LIST_PAGES {
            return Err(PluginFault::new(
                ErrorCode::Fault,
                "host.keys.list 分页游标重复或超过上限",
            ));
        }
    }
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
            client_version: CLIENT_VERSION.to_owned(),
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

pub(crate) async fn delete_state(
    host: &HostClient,
    request: &StateDeleteRequest,
) -> Result<StateDeleteResult, PluginFault> {
    metadata(host, "host.state.delete", request).await
}

/// 经宿主受管 HTTP 读取原始字节（支持最多 3 次 301/302/307/308 重定向）。
pub(crate) async fn http_get_bytes(
    host: &HostClient,
    url: &str,
    accept: &str,
    max_bytes: usize,
) -> Result<(u16, Vec<u8>), PluginFault> {
    let mut current_url = url.to_owned();
    for _ in 0..=MAX_HTTP_REDIRECTS {
        let mut response = host
            .http(
                HttpRequest {
                    method: "GET".to_owned(),
                    url: current_url.clone(),
                    headers: vec![
                        ("accept".to_owned(), accept.as_bytes().to_vec()),
                        ("user-agent".to_owned(), CLIENT_VERSION.as_bytes().to_vec()),
                    ],
                },
                Vec::new(),
            )
            .await
            .map_err(|err| wrap_fault("host.http", err))?;
        let status = response.status;
        if matches!(status, 301 | 302 | 307 | 308) {
            let location = response
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("location"))
                .and_then(|(_, v)| std::str::from_utf8(v).ok())
                .map(str::to_owned);
            let _ = response.body.close().await;
            if let Some(next_url) = location.filter(|u| u.starts_with("https://")) {
                current_url = next_url;
                continue;
            }
            return Ok((status, Vec::new()));
        }
        let mut stream = response.body;
        let mut body = Vec::new();
        while let Some(chunk) = stream
            .read()
            .await
            .map_err(|err| wrap_fault("host.http.stream_read", err))?
        {
            if body.len().saturating_add(chunk.len()) > max_bytes {
                let _ = stream.close().await;
                return Err(PluginFault::new(
                    ErrorCode::Fault,
                    "远程响应超过大小限制",
                ));
            }
            body.extend_from_slice(&chunk);
        }
        return Ok((status, body));
    }
    Err(PluginFault::new(ErrorCode::Fault, "远程请求重定向次数过多"))
}

/// 经宿主受管 HTTP 读取一个 JSON 文档（检查指纹库更新用）。
///
/// 返回 HTTP 状态与解析后的 JSON；非 2xx 时 JSON 为 `Null`。
pub(crate) async fn http_get_json(
    host: &HostClient,
    url: &str,
) -> Result<(u16, serde_json::Value), PluginFault> {
    let (status, body) =
        http_get_bytes(host, url, "application/json", MAXIMUM_JSON_HTTP_BYTES).await?;
    if !(200..300).contains(&status) {
        return Ok((status, serde_json::Value::Null));
    }
    let value = serde_json::from_slice(&body)
        .map_err(|_| PluginFault::new(ErrorCode::Fault, "远程响应不是有效 JSON"))?;
    Ok((status, value))
}

/// 单次流式模型探测的收集结果。
pub(crate) struct ModelStreamOutput {
    pub request_id: String,
    pub text: String,
    pub response_model: Option<String>,
}

/// 经宿主 `host.model.execute_stream` 发送一次探测并读取完整文本。
pub(crate) async fn execute_model_stream(
    host: &HostClient,
    request: &ModelExecuteRequest,
    body: Vec<u8>,
) -> Result<ModelStreamOutput, PluginFault> {
    let params = serde_json::to_value(request).map_err(|_| invalid_callback(MODEL_EXECUTE_STREAM))?;
    let started_reply = host
        .call(MODEL_EXECUTE_STREAM, params, body)
        .await
        .map_err(|err| wrap_fault(MODEL_EXECUTE_STREAM, err.into_plugin_fault()))?;
    let started: ModelStreamResult = serde_json::from_value(started_reply.result)
        .map_err(|_| invalid_callback(MODEL_EXECUTE_STREAM))?;

    let mut canonical_text = String::new();
    let mut wire_text = String::new();
    let mut response_model: Option<String> = None;
    let mut read_budget = INITIAL_STREAM_READ_BYTES;

    loop {
        let read_params = serde_json::to_value(&ModelStreamReadRequest {
            stream: started.stream.clone(),
            maximum_bytes: read_budget,
        })
        .map_err(|_| invalid_callback(MODEL_STREAM_READ))?;

        let reply = match host
            .call(MODEL_STREAM_READ, read_params, Vec::new())
            .await
            .map_err(|err| wrap_fault(MODEL_STREAM_READ, err.into_plugin_fault()))
        {
            Ok(reply) => reply,
            Err(err)
                if err.code == ErrorCode::Capacity
                    && (read_budget as usize) < MAX_EXECUTION_PAYLOAD_BYTES =>
            {
                let next = (read_budget as usize)
                    .saturating_mul(2)
                    .min(MAX_EXECUTION_PAYLOAD_BYTES);
                read_budget = u32::try_from(next).unwrap_or(u32::MAX);
                continue;
            }
            Err(err) => {
                let _ = close_model_stream(host, &started.stream).await;
                return Err(err);
            }
        };

        let meta: ModelStreamReadResult = match serde_json::from_value(reply.result) {
            Ok(meta) => meta,
            Err(_) => {
                let _ = close_model_stream(host, &started.stream).await;
                return Err(invalid_callback(MODEL_STREAM_READ));
            }
        };

        if !reply.payload.is_empty() {
            let batch = match ModelEventBatch::decode(&reply.payload) {
                Ok(batch) => batch,
                Err(_) => {
                    let _ = close_model_stream(host, &started.stream).await;
                    return Err(PluginFault::new(
                        ErrorCode::Fault,
                        "模型流事件批次解码失败",
                    ));
                }
            };
            for event in batch.events {
                if !event.facts.is_empty() {
                    for canonical in event.facts {
                        match canonical {
                            CanonicalEvent::Started { model: Some(model), .. }
                            | CanonicalEvent::Completed { model: Some(model), .. } => {
                                response_model = Some(model);
                            }
                            CanonicalEvent::TextDelta { text, .. } => {
                                canonical_text.push_str(&text);
                            }
                            _ => {}
                        }
                    }
                } else if let Some(wire) = event.wire {
                    extract_wire_text(&wire.payload, &mut wire_text, &mut response_model);
                }
            }
        }

        if meta.end {
            break;
        }
    }

    let text = if !canonical_text.is_empty() {
        canonical_text
    } else {
        wire_text
    };
    Ok(ModelStreamOutput {
        request_id: started.request_id,
        text,
        response_model,
    })
}

async fn close_model_stream(host: &HostClient, stream_id: &str) -> Result<(), PluginFault> {
    let params = serde_json::to_value(&ModelStreamCloseRequest {
        stream: stream_id.to_owned(),
    })
    .map_err(|_| invalid_callback(MODEL_STREAM_CLOSE))?;
    let _ = host
        .call(MODEL_STREAM_CLOSE, params, Vec::new())
        .await
        .map_err(SessionError::into_plugin_fault)?;
    Ok(())
}

/// 仅当宿主未提供 canonical 文本事件时，从 OpenAI Responses/Chat JSON wire 事件提取文本。
fn extract_wire_text(
    payload: &WirePayload,
    out: &mut String,
    response_model: &mut Option<String>,
) {
    let value = match payload {
        WirePayload::Json { data, .. } => Some(data),
        WirePayload::WebSocket { data: Some(data), .. } => Some(data),
        _ => None,
    };
    let Some(data) = value else {
        return;
    };
    if let Some(model) = data
        .get("model")
        .and_then(|v| v.as_str())
        .or_else(|| data.pointer("/response/model").and_then(|v| v.as_str()))
    {
        *response_model = Some(model.to_owned());
    }
    let event_type = data.get("type").and_then(|v| v.as_str()).unwrap_or_default();
    if event_type == "response.output_text.delta" {
        if let Some(delta) = data.get("delta").and_then(|v| v.as_str()) {
            out.push_str(delta);
        }
        return;
    }
    if let Some(delta) = data
        .pointer("/choices/0/delta/content")
        .and_then(|v| v.as_str())
    {
        out.push_str(delta);
    }
}

/// 控制参数型宿主回调：请求在 `params`，响应在 `reply.result`。
async fn metadata<I, O>(host: &HostClient, method: &str, input: &I) -> Result<O, PluginFault>
where
    I: Serialize,
    O: DeserializeOwned,
{
    let reply = host
        .call(
            method,
            serde_json::to_value(input).map_err(|_| invalid_callback(method))?,
            Vec::new(),
        )
        .await
        .map_err(|err| wrap_fault(method, err.into_plugin_fault()))?;
    serde_json::from_value(reply.result).map_err(|_| invalid_callback(method))
}

/// 二进制载荷型宿主回调（如 `host.auth.list`）：`params` 必须为 `{}`，请求与响应均在 `payload`。
async fn payload_call<I, O>(host: &HostClient, method: &str, input: &I) -> Result<O, PluginFault>
where
    I: Serialize,
    O: DeserializeOwned,
{
    let body = serde_json::to_vec(input).map_err(|_| invalid_callback(method))?;
    let reply = host
        .call(method, json!({}), body)
        .await
        .map_err(|err| wrap_fault(method, err.into_plugin_fault()))?;
    serde_json::from_slice(&reply.payload).map_err(|_| invalid_callback(method))
}

fn wrap_fault(method: &str, err: PluginFault) -> PluginFault {
    if err.message.contains(method) {
        err
    } else if err.message.is_empty() {
        PluginFault::new(err.code, format!("{method} 失败（{:?}）", err.code))
    } else {
        PluginFault::new(err.code, format!("{method} 失败（{:?}）：{}", err.code, err.message))
    }
}

fn invalid_callback(method: &str) -> PluginFault {
    PluginFault::new(
        ErrorCode::Fault,
        format!("{method} 返回了无法解析的回调结果"),
    )
}
