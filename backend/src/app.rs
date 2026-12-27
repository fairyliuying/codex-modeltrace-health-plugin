use crate::{command, management};
use gateway_plugin_sdk::client::{AuthorError, ComposedPlugin, PluginBuilder};

/// 组装插件处理器：管理页面与命令行。
///
/// # 错误
///
/// 清单与处理器声明不一致时返回错误。
pub fn plugin() -> Result<ComposedPlugin, AuthorError> {
    PluginBuilder::from_json(include_bytes!("../../plugin.json"))?
        .management(management::registration(), |call| async move {
            management::handle(call).await
        })?
        .command_line(command::registration(), |call| async move {
            command::handle(call).await
        })?
        .build()
}
