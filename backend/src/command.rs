use crate::{bank, runner};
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
                description: "显示当前生效指纹库的来源、提交、构建日期与候选模型数。".to_owned(),
                parameters: Vec::new(),
            },
            CommandDescriptor {
                name: "runs".to_owned(),
                description: "列出最近保存的检测记录摘要。".to_owned(),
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
            let active = bank::active_bank(&call.host).await;
            let info = &active.info;
            CommandResult {
                stdout: format!(
                    "指纹库 source={} schema={} built_at={} models={} commit={} embedded={}\n",
                    info.active_source,
                    info.schema,
                    info.built_at,
                    info.model_count,
                    info.source_commit,
                    info.embedded_commit
                ),
                stderr: String::new(),
                exit_code: 0,
                accounts: Vec::new(),
            }
        }
        "runs" if call.request.arguments.is_empty() => {
            let runs = runner::list_runs(&call.host).await?;
            let stdout = if runs.is_empty() {
                "暂无检测记录\n".to_owned()
            } else {
                runs.iter()
                    .map(|r| {
                        let verdict = r
                            .analysis
                            .as_ref()
                            .map(|a| format!("{} ({:.1}%)", a.accepted_model_name, a.probability * 100.0))
                            .unwrap_or_else(|| "无结论".to_owned());
                        format!(
                            "{} status={:?} model={} valid={}/{} verdict={}\n",
                            r.id,
                            r.status,
                            r.model_id,
                            r.valid_sequences.len(),
                            r.target_valid,
                            verdict
                        )
                    })
                    .collect()
            };
            CommandResult {
                stdout,
                stderr: String::new(),
                exit_code: 0,
                accounts: Vec::new(),
            }
        }
        _ => CommandResult {
            stdout: String::new(),
            stderr: "用法：ping | bank | runs\n".to_owned(),
            exit_code: 2,
            accounts: Vec::new(),
        },
    };
    Ok(TypedReply::new(result))
}
