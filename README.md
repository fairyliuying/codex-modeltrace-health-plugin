# Codex ModelTrace Health Plugin

[Codex Proxy RS](https://github.com/zyycn/codex-proxy-rs) 的账号模型指纹体检插件。通过宿主原生代理链路运行 [ModelTrace](https://github.com/xqy2006/ModelTrace) 行为指纹检测，快速判断当前账号/Key 实际响应的模型更接近指纹库中的哪个候选模型。

## 功能特性

- **开箱即用，无需 Docker**：ModelTrace v6 归因算法以 Rust 内置在插件中，并打包内置指纹库，装完即可使用。
- **凭据不进插件**：直接选择宿主里已配置的账号与 Key，发题走宿主原生代理链路，沿用原有路由与计费，插件不读取原始凭据。
- **实时归因与完整报告**：执行 3 轮指纹探测（支持重试、暂停、续测、停止与切页自动暂停），实时展示归因结论、置信度检查、家族分布、候选模型排名及检测历史。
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
