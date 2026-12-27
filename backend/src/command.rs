use crate::bank;
use gateway_plugin_sdk::{
    call::management::{CommandDescriptor, CommandInvocation, CommandRegistration, CommandResult},
    client::{TypedCall, TypedReply},
    PluginFault,
};

pub(crate) fn registration() -> CommandRegistration {
    CommandRegistration {
        commands: vec![
            CommandDescriptor {
                name: "ping".to_owned(),
                description: "返回插件连通性响应。".to_owned(),
                parameters: Vec::new(),
            },
            CommandDescriptor {
                name: "bank".to_owned(),
                description: "显示内置指纹库的来源提交、构建日期与候选模型数。".to_owned(),
                parameters: Vec::new(),
            },
        ],
    }
}

pub(crate) async fn handle(
    call: TypedCall<CommandInvocation>,
) -> Result<TypedReply<CommandResult>, PluginFault> {
    let result = match call.request.name.as_str() {
        "ping" if call.request.arguments.is_empty() => CommandResult {
            stdout: "modeltrace-health pong\n".to_owned(),
            stderr: String::new(),
            exit_code: 0,
            accounts: Vec::new(),
        },
        "bank" if call.request.arguments.is_empty() => {
            let info = bank::embedded_info();
            CommandResult {
                stdout: format!(
                    "指纹库 schema={} built_at={} models={} source_commit={}\n",
                    info.schema, info.built_at, info.model_count, info.source_commit
                ),
                stderr: String::new(),
                exit_code: 0,
                accounts: Vec::new(),
            }
        }
        _ => CommandResult {
            stdout: String::new(),
            stderr: "用法：ping | bank\n".to_owned(),
            exit_code: 2,
            accounts: Vec::new(),
        },
    };
    Ok(TypedReply::new(result))
}
