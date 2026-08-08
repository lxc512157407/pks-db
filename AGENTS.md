# AGENTS.md — PKS-DB 项目规范（ZCode 自动加载）

> 本文件是 ZCode 在本项目的指令文件，每次会话自动加载。所有 agent 必须遵守。
> 架构详情见 [`docs/architecture.md`](docs/architecture.md)；审核标准见 [`docs/AUDIT-SOP.md`](docs/AUDIT-SOP.md)。

## 项目一句话

PKS-DB 是纯 Rust 多形态数据库（嵌入式 / 传统 C/S / 分布式 / AI 原生 / 云原生），一套内核覆盖五种部署形态。核心是**管道 + 横切面**架构：一条二进制处理管道 + 钩子挂载点，横切能力以插件形式挂在挂载点上。

## ★ 核心开发范式：插件优先 + 钩子挂载（强制）

钩子管道已建好：[`src/hooks/`](src/hooks/) 的 `PksHook` trait（10 挂载点）+ `HookRegistry`。

**任何横切能力（权限/审计/加密/脱敏/CDC/监控/访问记录/热区/RLS…）默认做成 `PksHook` 插件，挂到挂载点，而不是写进主路径。**

### 三步法
1. **实现成 `PksHook`**：override 关心的挂载点方法（其余继承默认 noop）。功能逻辑全在插件里，主路径零改动。
2. **按需安装挂载**：builder/配置注册进 `HookRegistry`。安装即挂载，不安装即不存在。
3. **组合而非堆叠**：同一挂载点可挂多插件，按注册顺序执行。

### 挂载点速查（对应写数据流①~⑧）
| 挂载点 | 时机 | 可短路 | 谁执行 |
|:---|:---|:---|:---|
| `on_access` | ②认证前（凡到即记） | 否 | 入口层 |
| `before_gate`/`after_gate` | ③闸门（WAL前） | before可 | Leader |
| `before_wal`/`after_wal` | ④WAL落盘前后 | 否 | Leader |
| `before_batch`/`on_batch`/`after_batch` | ⑤攒批+Raft flow | on_batch可失败 | Leader |
| `before_node`/`after_node` | 节点(apply)前后 | 否 | Leader+Follower |

### 禁止的反模式
- ❌ 把横切逻辑散写到 `leader_dml`/`dispatch_sm9`/executor 主路径的每个分支
- ❌ 让主路径 import 具体插件类型（`XxxHook`）——主路径只认 `HookRegistry`
- ❌ 插件绕过挂载点直接改主路径状态

### 已有插件先例（都在 `src/hooks/adapters.rs`）
`AccessLogHook`(on_access) / `AuthzHook`·`FreshnessHook`(before_gate) / `HotRegionHook`·`AuditValueHook`(after_wal) / `AuditLeaderHook`·`AuditNodeHook`(after_gate/after_node) / `RaftFlowHook`(on_batch)。

### PR 自检
新功能必须回答："能做成 PksHook 插件挂载吗？如果写进了主路径——为什么不能做成插件？" 答不上来就回退重做。

详见 [`docs/architecture.md` §3.6](docs/architecture.md)。

## ★ 编译时按需打包（Feature）—— 与插件挂载是一体两面

插件优先解决"运行时按需挂载"；Feature 解决"编译时按需打包"。两者配合：
- **运行时**：不需要的能力不挂载钩子（安装即生效，不安装即不存在）
- **编译时**：不需要的能力不编译进二进制（`#[cfg(feature)]` 门控，控制包大小）

后续新功能尽量做成 Cargo feature，不用就不打包。现有功能（如 SM2/SM3/SM4/SM9 国密）
也应逐步 feature 化（`crypto-gm`，关掉=纯明文+API Key 认证）。

**Feature 设计原则**：
- 按使用场景切 feature，不按实现细节切（如 `crypto-gm` 整体国密，而非 sm2/sm3/sm4/sm9 各自一个——它们互相依赖拆不开）
- 每个 feature 必须有 fallback（关掉时降级而非崩溃）：如 crypto 关→PassthroughEncryptor 明文 / API Key 认证
- `default` feature 含生产必需项；`--no-default-features` + 挑选 feature = 最小化裁剪
- 改动面大的 feature 化（如 crypto，40+ 文件级联）用独立 PR 做，不夹带

## 三条日志线（数据安全讨论必须先分清）

讨论"日志/WAL/审计/丢失/防篡改"时，第一步先问指向哪条线，不能跨线混论：

| 线 | 模块 | 时机 | 记什么 | 崩溃恢复 |
|:---|:---|:---|:---|:---|
| **访问记录** | `record_access`/`AccessLogHook` | ②认证前（凡到即记，含失败/拒绝） | 谁/何时/调了什么/结果 | 不承担 |
| **WAL** | `GroupCommitWal`/bitcask region | ④认证后、攒批前（写被接受才进） | 原子化写动作(redo) | **只认 WAL+fsync** |
| **审计日志** | `AuditLogManager`/`AuditValueHook` | ④b数据实际变更时 | Old/New Value+影响行+操作人+SM3链 | 不承担 |

关键：访问记录在认证**之前**（还没验证就记）；WAL 只记被接受的写；审计记值变更（合规证据）。崩溃恢复结论只认 WAL+fsync。

## 工作纪律（硬约束）

- **禁 git reset/checkout/restore/硬 stash**：只 Edit 叠加改动。冲突直接说。build 绿 ≠ 无语义冲突。不要碰别人的 WIP 文件。
- **先验证再断言**：声称"已实现/已修"前必须 grep 源码核验（`file:line`+精确符号名，警惕同名陷阱）。引用行号前重新锚定（行号会漂移）。高风险结论亲自读，勿轻信子代理。
- **编译验证门**：改完跑 `cargo check --lib`（需把 `.cargo/config.toml` 的 linker 临时指向 VS18 Insiders，验证后还原回 VS2022 Community 路径——该路径实际不存在，仅占位）。
- **同函数陷阱**：`batch_sign`/`audit`/`scan` 等同名函数多个，逐个核对；死代码冒充修复（如独立的 `audit_log_persist.rs`）+ 注释撒谎是真实发生过的坑。
- **先读项目文档再动手**：用户提示 ≠ 结论；先梳理位置再写代码。

## 技术栈关键事实（避免重复踩坑）

- **存储引擎是 PaxBackend**（PAX 列存），bitcask 是 PaxBackend 的 L0 热区行缓冲（不是独立 KV 引擎）。
- **WAL 唯一在分布式入口**（`GroupCommitWal`，默认 1ms 窗口可配）；引擎层无 WAL（`pax_wal` 已删）。
- **攒批窗口默认 1ms**（不是 30~50ms，那是臆想）。
- **SM9 两认证面不可混**：用户会话（`sm9_auth_middleware`，跳过每请求配对）vs 节点 Raft（`node_auth`，每消息配对，默认关）。
- lib-test 路径有 ~11 个 pre-existing 错误（全在 `src/protocol/` 测试字面量缺字段 + 同事 WIP），非新引入；lib 本身 `cargo check` 零错误是验证标准。
- 权限闸门最终位置 = `RemoteShardBackend::leader_dml` 开头（WAL/Raft 之前）。
