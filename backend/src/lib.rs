//! 账号模型体检插件入口。
//!
//! 只做 ModelTrace 行为指纹检测：页面选择宿主已有账号与 Key，
//! 后端经宿主回调发题并归因。指纹库内置，更新与回滚由用户在页面手动触发。

mod app;
mod bank;
mod command;
mod cooling;
pub mod fingerprint;
mod host_calls;
mod management;
mod manifest;
mod runner;
mod settings;

pub use app::plugin;
pub use manifest::{manifest, PLUGIN_ID};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_and_plugin_build_cleanly() {
        let m = manifest().expect("plugin.json 清单应通过 SDK 校验");
        assert_eq!(m.name, "modeltrace-health");
        assert_eq!(m.state.len(), 4);
        let _ = plugin().expect("插件处理器组装应成功");
    }
}
