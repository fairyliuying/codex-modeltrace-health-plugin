# 账号模型体检 · ModelTrace 指纹插件

为 [Codex Proxy RS](https://github.com/zyycn/codex-proxy-rs) 提供的账号模型体检插件：
选择宿主已有账号与 Key，通过宿主原生代理链路运行
[ModelTrace](https://github.com/xqy2006/ModelTrace) 行为指纹检测，
判断请求模型的行为更接近指纹库中的哪个候选模型。

本插件为干净室重写，只保留 ModelTrace 一种检测方法，MIT 许可证。

## 设计决定

- **不用 Docker**：指纹算法移植为 Rust 随插件打包，指纹库
  （`vendor/modeltrace/data/unified_bank.json`，约 3 MB）内置，
  来源提交与文件哈希记录在 `vendor/modeltrace/SOURCE.json`。
- **更新由用户主动触发**：页面提供「检查更新」「下载并替换」与「回滚到内置指纹库」按钮；
  不后台自动检查、不自动下载。热更新经 `v6_portable` 解码与冒烟兼容门禁后，
  以 Base64 分片持久化至宿主私有状态 `host.state`（`bank` 命名空间），
  算法大版本变化随插件发版更新，不热更新代码。
- **凭据不进插件**：账号与 Key 只以 ID 选择，发题经宿主
  `host.model.execute_stream` 执行，沿用宿主路由、租约与计费；
  插件不读取原始凭据。
- **页面用宿主官方 UI 库**：Vue 3 + `@codex-proxy/ui`，
  与管理端保持原生观感，主题随宿主明暗切换。

## 功能概览

- **插件清单与状态**：manifest v2（management v2 + command_line），私有状态命名空间
  `runs`（16 槽位检测记录，最多替换最早的已结束任务）与 `bank`（检查记录与热更新分片，12 MiB / 96 条 / 单值 256 KiB）。
- **检测执行链路**（`backend/src/runner.rs`）：
  - 固定 3 轮 ModelTrace 随机整数选择挑战（308–342 个 1–355 整数），附 2 次重试预算（最多 5 次尝试）。
  - 单步探测路由（`POST api/runs/start` / `step` / `pause` / `resume` / `stop` / `delete`，`GET api/runs`），
    严格遵循宿主回调生命周期；支持暂停、人工续测、显式停止、切离页面自动暂停与每轮实时归因。
- **指纹归因引擎**（`backend/src/fingerprint/`）：数字解析、v6 特征提取、
  `v6_portable` 安全解码与 Absolute-Dominance v6 打分（多视角 PV/vMF/KRR、兄弟专家、
  联合后验与显著优势拒绝决策、家族聚合），7 组对照测试全部通过（误差 ≤ 1e-6）。
- **指纹库热更新与回滚**（`backend/src/bank.rs`）：
  - `GET api/bank`、`POST api/bank/check-update`、`POST api/bank/update`、`POST api/bank/rollback`。
  - 下载后先执行 `v6_portable` 兼容门禁（张量解码 + 候选对齐 + 合成样本冒烟打分），
    通过后分片写入 `host.state` 并按代际原子切换，随时可一键回滚至内置指纹库。
- **命令行**：`ping`、`bank`、`runs`。
- **前端页面**（`frontend/src/`）：账号 / Key / 模型 / 档位选择、执行控制（开始 / 暂停 / 继续 / 停止）、
  实时归因与检测报告（结论、拒判条件、家族分布、候选排名、探测明细、复制诊断摘要）、
  指纹库更新与回滚、16 槽位检测历史。

## 结构

```text
plugin.json            插件清单（作者清单，打包时由 CLI 补全）
backend/               Rust 后端（gateway-plugin-sdk，git 依赖锁定 rev）
  src/main.rs          会话入口与握手校验
  src/app.rs           处理器组装（management + command_line）
  src/management.rs    管理路由（快照/模型/检测执行/指纹库更新与回滚）
  src/runner.rs        3 轮检测执行器、重试预算、实时归因与 runs 持久化
  src/host_calls.rs    宿主回调封装（账号/Key/模型流/状态/受管 HTTP）
  src/bank.rs          内置指纹库、host.state 分片热更新、兼容门禁与回滚
  src/command.rs       命令行（ping / bank / runs）
  src/fingerprint.rs   指纹归因 API（解析/校验/归因入口/家族聚合）
  src/fingerprint/     静态表、特征提取、安全张量解码与 v6 打分引擎
  tests/parity.rs      与上游 Python 的对照测试
frontend/              Vue 3 + @codex-proxy/ui 页面（Vite 构建为 app.js/app.css）
  src/App.vue          主页面（检测设置/指纹库管理/检测历史）
  src/components/      RunReport.vue（实时归因与检测报告）
  src/api.ts           管理路由请求封装与类型定义
vendor/modeltrace/     指纹库快照、来源记录与上游许可证
scripts/package.sh     构建并打包插件
```

## 构建与打包

需要 Rust 工具链、Node.js 24+、pnpm，以及宿主插件打包 CLI
`cpr-plugin`（见宿主仓库插件 SDK 文档）。

```bash
./scripts/package.sh                      # 默认目标为当前平台
./scripts/package.sh x86_64-unknown-linux-gnu
```

脚本依次构建前端、构建后端 release 二进制，再用 `cpr-plugin package`
生成安装包到 `dist/`。之后在宿主「插件管理」中上传包或按 GitHub
仓库安装。

> 注意：`engines.codex-proxy-rs` 当前声明 `>=3.33.0, <4.0.0`，
> SDK 依赖锁定宿主 main 的一个提交。正式发布前需按目标宿主版本
> 调整范围并实机验证；SDK 仍为实验阶段，升级宿主时同步更新 rev。

## 许可证与来源

本插件 MIT 许可证。ModelTrace 算法与指纹库为 MIT（xqy2006），
宿主 SDK 与 UI 库为 Apache-2.0。详见 [NOTICE](NOTICE)。
