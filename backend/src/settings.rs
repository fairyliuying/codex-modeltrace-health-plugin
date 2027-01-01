//! 用户测试设置，保存在宿主 host.state 中，跨页面会话恢复。

use crate::{host_calls, runner};
use gateway_plugin_sdk::{
    call::host::StatePutRequest, client::HostClient, ErrorCode, PluginFault,
};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

const NAMESPACE: &str = "settings";
const KEY: &str = "current";
static SETTINGS_LOCK: Mutex<()> = Mutex::const_new(());

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Settings {
    pub client_key_id: String,
    pub model_id: String,
    pub reasoning_effort: String,
    pub rounds: usize,
    pub concurrency: usize,
    pub operating_point: String,
}

impl Settings {
    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        if self.client_key_id.len() > 256 || self.model_id.len() > 256 {
            return Err("设置中的 Key 或模型无效");
        }
        if !(1..=5).contains(&self.rounds) {
            return Err("测试轮数须为 1–5");
        }
        if !(1..=10).contains(&self.concurrency) {
            return Err("并发数量须为 1–10");
        }
        if !runner::REASONING_EFFORTS.contains(&self.reasoning_effort.as_str()) {
            return Err("思考档位无效");
        }
        if !matches!(self.operating_point.as_str(), "default" | "relaxed" | "strict") {
            return Err("归因档位无效");
        }
        Ok(())
    }
}

pub(crate) async fn load(host: &HostClient) -> Result<Option<Settings>, PluginFault> {
    let result = host_calls::get_state(host, NAMESPACE, KEY).await?;
    let Some(record) = result.record else {
        return Ok(None);
    };
    let settings: Settings = serde_json::from_value(record.value)
        .map_err(|_| PluginFault::new(ErrorCode::Fault, "已保存的设置无法解析"))?;
    settings
        .validate()
        .map_err(|message| PluginFault::new(ErrorCode::Fault, message))?;
    Ok(Some(settings))
}

pub(crate) async fn save(host: &HostClient, settings: &Settings) -> Result<(), PluginFault> {
    let _guard = SETTINGS_LOCK.lock().await;
    let value = serde_json::to_value(settings)
        .map_err(|_| PluginFault::new(ErrorCode::Fault, "设置无法序列化"))?;
    let mut conflict = None;
    for _ in 0..5 {
        let existing = host_calls::get_state(host, NAMESPACE, KEY).await?;
        let request = StatePutRequest {
            namespace: NAMESPACE.to_owned(),
            key: KEY.to_owned(),
            value: value.clone(),
            expected_version: existing.record.map(|record| record.version),
        };
        match host_calls::put_state(host, &request).await {
            Ok(_) => return Ok(()),
            Err(err) if err.code == ErrorCode::Conflict => conflict = Some(err),
            Err(err) => return Err(err),
        }
    }
    Err(conflict.unwrap_or_else(|| PluginFault::new(ErrorCode::Conflict, "设置保存冲突")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_validation() {
        let value = serde_json::json!({
            "clientKeyId": "key-1",
            "modelId": "gpt-5.4",
            "reasoningEffort": "high",
            "rounds": 4,
            "concurrency": 2,
            "operatingPoint": "strict"
        });
        let mut settings: Settings = serde_json::from_value(value.clone()).unwrap();
        assert!(settings.validate().is_ok());
        assert_eq!(serde_json::to_value(&settings).unwrap(), value);
        settings.concurrency = 11;
        assert!(settings.validate().is_err());
        settings.concurrency = 2;
        settings.reasoning_effort = "invalid".to_owned();
        assert!(settings.validate().is_err());
    }
}
