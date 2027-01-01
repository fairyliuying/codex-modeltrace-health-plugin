//! 通过宿主管理接口读取分组，并执行降智冷却与恢复。
use crate::host_calls;
use gateway_plugin_sdk::{
    call::{
        host::StatePutRequest,
        middleware::{http::Version, MiddlewareHeader},
    },
    client::{HostClient, HttpBody, HttpFrame, HttpRequest},
    ErrorCode, PluginFault,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use tokio::sync::Mutex;

const NAMESPACE: &str = "cooling";
const CONFIG_KEY: &str = "config";
const SHARDS: u64 = 8;
static LOCK: Mutex<()> = Mutex::const_new(());

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Group {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct GroupOption {
    pub id: String,
    pub name: String,
    #[serde(default = "enabled_default")]
    pub enabled: bool,
}

fn enabled_default() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Config {
    pub cooling_group_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Origin {
    original_group_ids: Vec<String>,
    cooling_group_id: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct MoveResult {
    pub account_id: String,
    pub groups: Vec<Group>,
    pub group_ids: Vec<String>,
    pub can_restore: bool,
    pub warning: Option<String>,
}

fn fault(message: impl Into<String>) -> PluginFault {
    PluginFault::new(ErrorCode::Rejected, message)
}

pub(crate) fn error_text(err: &PluginFault) -> String {
    if err.message.is_empty() {
        format!("{:?}", err.code)
    } else {
        err.message.clone()
    }
}

async fn admin(
    host: &HostClient,
    method: &str,
    uri: &str,
    data: Option<Value>,
) -> Result<Value, PluginFault> {
    let body = match data {
        Some(value) => HttpBody::from_bytes(
            serde_json::to_vec(&value).map_err(|_| fault("管理接口请求编码失败"))?,
        ),
        None => HttpBody::empty(),
    };
    let mut response = host
        .dispatch_http(HttpRequest {
            settings: Value::Null,
            method: method.to_owned(),
            uri: uri.to_owned(),
            version: Version::Http11,
            headers: vec![MiddlewareHeader {
                name: "content-type".to_owned(),
                value: b"application/json".to_vec(),
            }],
            timeout_ms: Some(15_000),
            body,
        })
        .await?;
    if !(200..300).contains(&response.status) {
        let _ = response.body.close().await;
        return Err(fault(format!(
            "宿主管理接口 {method} {uri} 失败（HTTP {}）",
            response.status
        )));
    }
    let mut bytes = Vec::new();
    loop {
        match response.body.read().await {
            Ok(Some(HttpFrame::Data(chunk))) => {
                if bytes.len() + chunk.len() > 2 * 1024 * 1024 {
                    let _ = response.body.close().await;
                    return Err(fault("宿主管理接口响应过大"));
                }
                bytes.extend(chunk);
            }
            Ok(Some(HttpFrame::Trailers(_))) => {}
            Ok(None) => break,
            Err(err) => {
                let _ = response.body.close().await;
                return Err(err);
            }
        }
    }
    let value: Value =
        serde_json::from_slice(&bytes).map_err(|_| fault("宿主管理接口返回了无效 JSON"))?;
    if value["code"] != 200 {
        return Err(fault(format!(
            "宿主管理接口 {method} {uri} 失败（HTTP {}）",
            response.status
        )));
    }
    Ok(value["data"].clone())
}

async fn list_all(
    host: &HostClient,
    path: &str,
    extra: &str,
    size: usize,
) -> Result<Vec<Value>, PluginFault> {
    let mut result = Vec::new();
    let mut seen = BTreeSet::new();
    for page in 1..=1000 {
        let uri = format!("{path}?page={page}&pageSize={size}{extra}");
        let data = admin(host, "GET", &uri, None).await?;
        let items = data["items"]
            .as_array()
            .ok_or_else(|| fault(format!("宿主管理接口 {path} 缺少 items")))?;
        for item in items {
            let id = item["id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or_else(|| fault(format!("宿主管理接口 {path} 返回了无效 ID")))?;
            if !seen.insert(id.to_owned()) {
                return Err(fault(format!("宿主管理接口 {path} 分页重复，请刷新后重试")));
            }
            result.push(item.clone());
        }
        let last_page = data["page"]["totalPages"]
            .as_u64()
            .is_some_and(|total| page as u64 >= total);
        if items.is_empty() || items.len() < size || last_page {
            return Ok(result);
        }
    }
    Err(fault(format!("宿主管理接口 {path} 数据过多")))
}

pub(crate) async fn list_groups(host: &HostClient) -> Result<Vec<GroupOption>, PluginFault> {
    list_all(host, "/api/admin/account-groups/options", "", 200)
        .await?
        .into_iter()
        .map(|item| serde_json::from_value(item).map_err(|_| fault("宿主返回的分组信息格式错误")))
        .collect()
}

fn parse_groups(item: &Value) -> Result<Vec<Group>, PluginFault> {
    let groups: Vec<Group> = serde_json::from_value(item["groups"].clone())
        .map_err(|_| fault("宿主返回的账号分组信息缺失或格式错误"))?;
    if groups.iter().any(|group| group.id.is_empty()) {
        return Err(fault("宿主返回的账号分组 ID 无效"));
    }
    Ok(groups)
}

pub(crate) async fn account_groups(
    host: &HostClient,
) -> Result<HashMap<String, Vec<Group>>, PluginFault> {
    let items = list_all(host, "/api/admin/accounts", "&provider=openai", 100).await?;
    items
        .into_iter()
        .map(|item| {
            let id = item["id"]
                .as_str()
                .ok_or_else(|| fault("宿主返回的账号 ID 无效"))?
                .to_owned();
            Ok((id, parse_groups(&item)?))
        })
        .collect()
}

async fn live_groups(host: &HostClient, account_id: &str) -> Result<Vec<Group>, PluginFault> {
    // 移组前读取实时管理数据；缺少分组字段时不能当作无分组处理。
    for page in 1..=1000 {
        let uri = format!("/api/admin/accounts?page={page}&pageSize=100&provider=openai");
        let data = admin(host, "GET", &uri, None).await?;
        let items = data["items"]
            .as_array()
            .ok_or_else(|| fault("宿主账号列表缺少 items"))?;
        if let Some(item) = items
            .iter()
            .find(|item| item["id"].as_str() == Some(account_id))
        {
            return parse_groups(item);
        }
        let last_page = data["page"]["totalPages"]
            .as_u64()
            .is_some_and(|total| page as u64 >= total);
        if items.len() < 100 || last_page {
            return Err(fault("未找到该账号，分组未确认"));
        }
    }
    Err(fault("宿主账号数据过多"))
}

async fn read<T: for<'de> Deserialize<'de> + Default>(
    host: &HostClient,
    key: &str,
) -> Result<(T, Option<u64>), PluginFault> {
    let result = host_calls::get_state(host, NAMESPACE, key).await?;
    match result.record {
        None => Ok((T::default(), None)),
        Some(record) => {
            let value = serde_json::from_value(record.value)
                .map_err(|_| fault("已保存的降智冷却数据无法解析"))?;
            Ok((value, Some(record.version)))
        }
    }
}

async fn write<T: Serialize>(
    host: &HostClient,
    key: &str,
    value: &T,
    version: Option<u64>,
) -> Result<(), PluginFault> {
    let value = serde_json::to_value(value).map_err(|_| fault("降智冷却数据序列化失败"))?;
    let size = serde_json::to_vec(&value)
        .map_err(|_| fault("降智冷却数据序列化失败"))?
        .len();
    if size > 250_000 {
        return Err(fault("降智冷却保存记录已满，请先恢复部分账号"));
    }
    host_calls::put_state(
        host,
        &StatePutRequest {
            namespace: NAMESPACE.to_owned(),
            key: key.to_owned(),
            value,
            expected_version: version,
        },
    )
    .await?;
    Ok(())
}

pub(crate) async fn load_config(host: &HostClient) -> Result<Config, PluginFault> {
    read::<Config>(host, CONFIG_KEY)
        .await
        .map(|(config, _)| config)
}

pub(crate) async fn save_config(host: &HostClient, config: Config) -> Result<Config, PluginFault> {
    let _guard = LOCK.lock().await;
    if !config.cooling_group_id.is_empty() {
        let groups = list_groups(host).await?;
        let selected = groups
            .iter()
            .find(|group| group.id == config.cooling_group_id)
            .ok_or_else(|| fault("所选降智冷却分组不存在，请刷新后重试"))?;
        if !selected.enabled {
            return Err(fault("所选降智冷却分组已停用，请选择其他分组"));
        }
    }
    let (_, version) = read::<Config>(host, CONFIG_KEY).await?;
    write(host, CONFIG_KEY, &config, version).await?;
    Ok(config)
}

fn shard(account_id: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in account_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("origins-{}", hash % SHARDS)
}

fn ids(groups: &[Group]) -> Vec<String> {
    groups.iter().map(|group| group.id.clone()).collect()
}

fn same_groups(a: &[String], b: &[String]) -> bool {
    a.iter().collect::<BTreeSet<_>>() == b.iter().collect::<BTreeSet<_>>()
}

fn restorable(origin: Option<&Origin>, current: &[String]) -> bool {
    origin.is_some_and(|origin| current.contains(&origin.cooling_group_id))
}

#[derive(Default)]
pub(crate) struct OriginIndex {
    entries: HashMap<String, Origin>,
}

impl OriginIndex {
    pub(crate) fn can_restore(&self, account_id: &str, current: &[String]) -> bool {
        restorable(self.entries.get(account_id), current)
    }
}

pub(crate) async fn load_origins(host: &HostClient) -> Result<OriginIndex, PluginFault> {
    let mut index = OriginIndex::default();
    for i in 0..SHARDS {
        let (entries, _) = read::<BTreeMap<String, Origin>>(host, &format!("origins-{i}")).await?;
        index.entries.extend(entries);
    }
    Ok(index)
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Action {
    Cool,
    Restore,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MoveRequest {
    pub account_id: String,
    pub action: Action,
    pub cooling_group_id: String,
}

async fn set_groups(
    host: &HostClient,
    account_id: &str,
    target: &[String],
) -> Result<Vec<Group>, PluginFault> {
    admin(
        host,
        "POST",
        "/api/admin/accounts/batch-update",
        Some(json!({ "accountIds": [account_id], "groupIds": target })),
    )
    .await?;
    let actual = live_groups(host, account_id).await?;
    if !same_groups(&ids(&actual), target) {
        return Err(fault("宿主返回的账号分组与预期不一致"));
    }
    Ok(actual)
}

fn check_request(config: &Config, request: &MoveRequest) -> Result<(), PluginFault> {
    if request.account_id.is_empty() || request.account_id.len() > 256 {
        return Err(fault("账号 ID 无效"));
    }
    if config.cooling_group_id.is_empty() {
        return Err(fault("请先在“设置”中选择降智冷却分组"));
    }
    if request.cooling_group_id != config.cooling_group_id {
        return Err(fault("降智冷却分组设置已变化，请刷新后重试"));
    }
    Ok(())
}

async fn cool(
    host: &HostClient,
    account_id: &str,
    cooling: &str,
) -> Result<MoveResult, PluginFault> {
    let available = list_groups(host).await?;
    let target = available
        .iter()
        .find(|group| group.id == cooling)
        .ok_or_else(|| fault("降智冷却分组已不存在，请重新选择"))?;
    if !target.enabled {
        return Err(fault("降智冷却分组已停用，请重新选择"));
    }
    let current = ids(&live_groups(host, account_id).await?);
    let key = shard(account_id);
    let (mut origins, version) = read::<BTreeMap<String, Origin>>(host, &key).await?;
    if current.iter().any(|id| id == cooling) || restorable(origins.get(account_id), &current) {
        return Err(fault("该账号已在降智冷却分组中，请刷新后查看"));
    }

    // 必须先持久化原分组；保存失败时不移动账号。
    origins.insert(
        account_id.to_owned(),
        Origin {
            original_group_ids: current,
            cooling_group_id: cooling.to_owned(),
        },
    );
    write(host, &key, &origins, version).await?;

    let actual = set_groups(host, account_id, &[cooling.to_owned()])
        .await
        .map_err(|err| {
            fault(format!(
                "降智冷却未确认完成：{}。原分组记录已保留，请刷新后检查账号分组",
                error_text(&err)
            ))
        })?;
    let group_ids = ids(&actual);
    Ok(MoveResult {
        account_id: account_id.to_owned(),
        can_restore: group_ids.iter().any(|id| id == cooling),
        groups: actual,
        group_ids,
        warning: None,
    })
}

fn original_groups(origin: Option<&Origin>) -> Result<&Origin, PluginFault> {
    origin.ok_or_else(|| fault("没有保存该账号移入降智冷却分组前的原分组，无法恢复"))
}

async fn restore(host: &HostClient, account_id: &str) -> Result<MoveResult, PluginFault> {
    let key = shard(account_id);
    let (mut origins, version) = read::<BTreeMap<String, Origin>>(host, &key).await?;
    let origin = original_groups(origins.get(account_id))?.clone();
    let current = ids(&live_groups(host, account_id).await?);
    if !current.contains(&origin.cooling_group_id) {
        return Err(fault(
            "该账号已不在原记录的降智冷却分组中，未修改分组，请刷新后查看",
        ));
    }
    let actual = set_groups(host, account_id, &origin.original_group_ids)
        .await
        .map_err(|err| {
            fault(format!(
                "恢复分组未确认完成：{}。原分组记录已保留，请刷新后检查账号分组",
                error_text(&err)
            ))
        })?;
    origins.remove(account_id);
    let warning = write(host, &key, &origins, version)
        .await
        .err()
        .map(|err| format!("账号分组已恢复，但清理原分组记录失败：{}", error_text(&err)));
    Ok(MoveResult {
        account_id: account_id.to_owned(),
        group_ids: ids(&actual),
        groups: actual,
        can_restore: false,
        warning,
    })
}

pub(crate) async fn move_account(
    host: &HostClient,
    request: MoveRequest,
) -> Result<MoveResult, PluginFault> {
    let _guard = LOCK.lock().await;
    let config = load_config(host).await?;
    check_request(&config, &request)?;
    match request.action {
        Action::Cool => cool(host, &request.account_id, &config.cooling_group_id).await,
        Action::Restore => restore(host, &request.account_id).await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_original_groups_cannot_be_restored() {
        let err = original_groups(None).unwrap_err();
        assert!(err.message.contains("无法恢复"));
        let empty = Origin {
            original_group_ids: vec![],
            cooling_group_id: "cold".to_owned(),
        };
        assert!(original_groups(Some(&empty))
            .unwrap()
            .original_group_ids
            .is_empty());
        assert!(restorable(Some(&empty), &["cold".to_owned()]));
        assert!(!restorable(Some(&empty), &["other".to_owned()]));
    }

    #[test]
    fn malformed_membership_is_not_treated_as_ungrouped() {
        assert!(parse_groups(&json!({"id": "a"})).is_err());
        assert!(parse_groups(&json!({"groups": [{"id": "g"}]})).is_err());
        assert!(parse_groups(&json!({"groups": []})).unwrap().is_empty());
        assert_eq!(
            parse_groups(
                &json!({"groups": [{"id":"g","name":"分组","color":"#fff","enabled":true}]})
            )
            .unwrap(),
            vec![Group {
                id: "g".to_owned(),
                name: "分组".to_owned()
            }]
        );
    }

    #[test]
    fn requires_configured_and_unchanged_cooling_group() {
        let request = || MoveRequest {
            account_id: "a".to_owned(),
            action: Action::Cool,
            cooling_group_id: "cold".to_owned(),
        };
        assert!(check_request(&Config::default(), &request()).is_err());
        assert!(check_request(
            &Config {
                cooling_group_id: "other".to_owned()
            },
            &request()
        )
        .is_err());
        assert!(check_request(
            &Config {
                cooling_group_id: "cold".to_owned()
            },
            &request()
        )
        .is_ok());
    }
}
