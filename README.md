# Codex ModelTrace Health Plugin

[Codex Proxy RS](https://github.com/zyycn/codex-proxy-rs) 的账号模型指纹体检插件。通过宿主原生代理链路运行 [ModelTrace](https://github.com/xqy2006/ModelTrace) 行为指纹检测，快速判断当前账号/Key 实际响应的模型更接近指纹库中的哪个候选模型。

## 功能特性

- **开箱即用，无需 Docker**：ModelTrace v6 归因算法以 Rust 内置在插件中，并打包内置指纹库，装完即可使用。
- **凭据不进插件**：直接选择宿主里已配置的账号与 Key，发题走宿主原生代理链路，沿用原有路由与计费，插件不读取原始凭据。
- **批量账号列表**：顶部精简设置计量 Key、请求模型、测试轮数（1–5，默认 3）、并发数量（1–10，默认 3）、思考档位（默认 low）和归因档位。账号以可多选列表展示，开始测试后按并发数推进，并在列表中显示排队、进度和每个账号的最近结果。
- **实时归因与完整报告**：默认 3 轮指纹探测，可配置为 1–5 轮。每个账号保留最近一次结果（最多 128 个槽位，同一账号重复测试会复用自己的槽位）。详情按需打开完整报告。

## 批量执行说明

宿主回调绑定当前父调用：管理请求结束后，父调用会取消未完成的执行，流式句柄也不能在创建它的父调用之外继续使用。因此插件进程不能在没有活动管理请求时用后台任务安全调用 `host.model.execute_stream` 或 `host.state.*`。

批量队列由页面驱动：每个账号的每一步仍是一次管理请求，结果逐步写入后端。页面保持打开时，切换浏览器标签不会暂停队列。关闭或刷新插件页面会中断尚未完成的队列；已经写入的各账号最近结果会保留，重新打开后可在列表中看到。
- **指纹库手动更新与回滚**：支持在页面中手动检查上游指纹库更新、下载替换并校验，出现异常时可一键回滚至内置库。
- **原生界面体验**：基于宿主官方 UI 库 [`@codex-proxy/ui`](https://zyycn.github.io/codex-proxy-ui/) 构建，自动跟随管理端明暗主题。

## 安装

要求宿主版本：`Codex Proxy RS >= 3.33.0, < 4.0.0`。

### 方式一：通过 GitHub 仓库安装（推荐）

1. 打开 Codex Proxy RS 管理端 → **插件管理** → **从 GitHub 安装**。
2. 输入仓库名：`fairyliuying/codex-modeltrace-health-plugin`，选择对应平台的 `.tar.gz` 安装包即可。

### 方式二：手动上传安装包

1. 前往本仓库的 [Releases](https://github.com/fairyliuying/codex-modeltrace-health-plugin/releases) 页面，下载对应平台的 `.tar.gz` 安装包。
2. 在宿主「插件管理」中上传安装包并启用。

> 当前宿主支持的插件目标平台为 `x86_64-unknown-linux-gnu`、`aarch64-unknown-linux-gnu`、`aarch64-apple-darwin`。

## 本地构建与打包

构建环境需要 Rust 工具链、Node.js 24+、pnpm，以及宿主插件打包工具 `cpr-plugin`。

```bash
./scripts/package.sh                      # 打包当前平台
./scripts/package.sh x86_64-unknown-linux-gnu
```

打包产物与校验文件生成在 `dist/` 目录中。

## 致谢与许可证

- 宿主框架与 UI 库：[Codex Proxy RS](https://github.com/zyycn/codex-proxy-rs) / [`@codex-proxy/ui`](https://zyycn.github.io/codex-proxy-ui/)（Apache-2.0）
- 指纹算法与指纹库：[ModelTrace](https://github.com/xqy2006/ModelTrace)（MIT，xqy2006）
- 设计参考：[codex-model-health-plugin](https://github.com/R-lmmortal/codex-model-health-plugin)

本插件采用 MIT 许可证发布，第三方声明见 [NOTICE](NOTICE)。
