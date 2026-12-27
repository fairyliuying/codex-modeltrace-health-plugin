//! 账号模型体检插件入口。
//!
//! 只做 ModelTrace 行为指纹检测：页面选择宿主已有账号与 Key，
//! 后端经宿主回调发题并归因。指纹库内置，更新由用户在页面手动触发。

mod app;
mod bank;
mod command;
pub mod fingerprint;
mod host_calls;
mod management;
mod manifest;

pub use app::plugin;
pub use manifest::{manifest, PLUGIN_ID};
