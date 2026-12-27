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
- **更新由用户主动触发**：页面提供「检查更新」按钮，点击后才比较内置
  指纹库来源提交与上游该文件的最新提交；不后台自动检查、不自动下载。
  算法大版本变化随插件发版更新，不热更新代码。
- **凭据不进插件**：账号与 Key 只以 ID 选择，发题经宿主
  `host.model.execute_stream` 执行，沿用宿主路由、租约与计费；
  插件不读取原始凭据。
- **页面用宿主官方 UI 库**：Vue 3 + `@codex-proxy/ui`，
  与管理端保持原生观感，主题随宿主明暗切换。

## 当前状态

已完成：

- 插件清单（manifest v2，management v2 + command_line）、状态命名空间
  （`runs` 检测记录、`bank` 更新检查记录）。
- 后端管理路由：`GET api/snapshot`（账号 / Key / 指纹库信息）、
  `POST api/models`（按 Key 查可见模型）、`GET api/bank`、
  `POST api/bank/check-update`（手动检查指纹库更新并记录检查结果）。
- 命令行：`ping`、`bank`。
- 前端页面：账号 / Key / 模型选择、指纹库信息与检查更新、历史占位。
- **指纹归因算法的 Rust 移植**（`backend/src/fingerprint/`）：数字解析
  （含字母分隔切分 run、取最长 run）、v6 特征提取、指纹库张量解码与
  Absolute-Dominance v6 打分（多视角 PV/vMF/KRR、兄弟专家、联合后验与
  显著优势拒绝决策、家族聚合）。只移植归因路径，不含录入/建库与题目
  生成；内置库恒为 v6 统一库，上游单模型 fallback 不移植。
  与上游 Python 实现的对照测试在 `backend/tests/parity.rs`
  （期望值由 `scripts/gen_parity_vectors.py` 生成）：7 个归因案例的
  预测/决策/排名精确一致，概率类数值误差在 1e-6 容差内。

未完成（明确返回未实现，不伪造结果）：

- 检测执行：3 轮发题、暂停/续测、重试预算、报告与历史落盘
  （`POST api/runs/start` 当前返回 501；归因入口已就绪，待接宿主发题）。
- 指纹库下载替换（`POST api/bank/update` 当前返回 501）：
  待确认插件私有数据目录约定后实现校验、兼容门禁与回滚。

## 结构

```text
plugin.json            插件清单（作者清单，打包时由 CLI 补全）
backend/               Rust 后端（gateway-plugin-sdk，git 依赖锁定 rev）
  src/main.rs          会话入口与握手校验
  src/app.rs           处理器组装（management + command_line）
  src/management.rs    管理路由
  src/host_calls.rs    宿主回调封装（账号/Key/模型/状态/受管 HTTP）
  src/bank.rs          内置指纹库元信息
  src/fingerprint.rs   指纹归因 API（解析/归因入口/家族聚合）
  src/fingerprint/     静态表、特征提取、张量解码与 v6 打分引擎
  tests/parity.rs      与上游 Python 的对照测试
frontend/              Vue 3 + @codex-proxy/ui 页面（Vite 构建为 app.js/app.css）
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
