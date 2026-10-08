# AGENTS.md — PKS-DB 项目规范（AI 协作与贡献者规范）

> 本文件是项目级 AI 协作规范（AGENTS.md 标准），供 ZCode 等 agent 与人类贡献者共同遵守。
> 架构详情见 [`docs/architecture.md`](docs/architecture.md)；审核标准见 [`docs/AUDIT-SOP.md`](docs/AUDIT-SOP.md)。

## 项目一句话

PKS-DB 是纯 Rust 多形态数据库（嵌入式 / 传统 C/S / 分布式 / AI 原生 / 云原生），一套内核覆盖五种部署形态。核心是**管道 + 横切面**架构：一条二进制处理管道 + 钩子挂载点，横切能力以插件形式挂在挂载点上。

## ★ 核心开发范式：插件优先 + 钩子挂载（强制）

钩子管道已建好：[`crates/pks-hooks/`](crates/pks-hooks/) 的 `PksHook` trait（14 挂载点：写路径 11 + 读路径 3，含批量闸门变体 `before_gate_many`；trait 另有 name/mutates_result/is_leader/leader_addr 四个元方法不算挂载点）+ `HookRegistry`（Plan34 拆分；root `src/hooks/` 仅余转发 shim）。

**任何横切能力（权限/审计/加密/脱敏/CDC/监控/访问记录/热区/RLS…）默认做成 `PksHook` 插件，挂到挂载点，而不是写进主路径。**

### 三步法
1. **实现成 `PksHook`**：override 关心的挂载点方法（其余继承默认 noop）。功能逻辑全在插件里，主路径零改动。
2. **按需安装挂载**：builder/配置注册进 `HookRegistry`。安装即挂载，不安装即不存在。
3. **组合而非堆叠**：同一挂载点可挂多插件，按注册顺序执行。

### 挂载点速查（对应写数据流①~⑧）
| 挂载点 | 时机 | 可短路 | 谁执行 |
|:---|:---|:---|:---|
| `on_access` | ②认证前（凡到即记） | 否 | 入口层 |
| `before_gate`/`before_gate_many`/`after_gate` | ③闸门（WAL前；many=批量入口变体，Authz/Rls/OwnershipGate 双实现） | before可 | Leader |
| `before_wal`/`after_wal` | ④WAL落盘前后 | 否 | Leader |
| `before_batch`/`on_batch`/`after_batch` | ⑤攒批+Raft flow | on_batch可失败 | Leader |
| `before_node`/`after_node` | 节点(apply)前后 | 否 | Leader+Follower |
| `on_query`/`before_scan`/`on_result` | 读路径（plan40 P0）：查询解析后 / 扫描前 / 结果返回前 | 前两者可 Deny 短路；on_result 可改写 | 入口层/执行器 |

### 禁止的反模式
- ❌ 把横切逻辑散写到 `leader_dml`/`dispatch_sm9`/executor 主路径的每个分支
- ❌ 让主路径 import 具体插件类型（`XxxHook`）——主路径只认 `HookRegistry`
- ❌ 插件绕过挂载点直接改主路径状态

### 已有插件先例（`crates/pks-engine/src/hooks/adapters/`，按插件分文件）
写路径先例：`AccessLogHook`·`JwtAuthHook`·`AlertWebhookHook`(on_access) / `AuthzHook`·`FreshnessHook`·`IntentDefenseHook`·`RlsHook`·`OwnershipGateHook`(before_gate) / `HotRegionHook`·`AuditValueHook`·`CdcHook`(after_wal) / `AuditLeaderHook`(after_gate)·`AuditNodeHook`(after_node) / `RaftFlowHook`(on_batch)；读路径先例（plan40 P0）：`QueryAuditHook`(on_query) / `MaskingHook`(on_result)。engine 侧 16 个 + engine 外 2 个（`pks-executor` ColumnSecurityHook(on_result，列级安全已从 select 主路径迁出)、`pks-distributed` ReconciliationHook(after_batch 对账)）= **全仓 18 个生产 `impl PksHook`**。全量清册以 grep 为准（文档不写行号，防漂移）：`grep -rn "impl PksHook for" crates/ --include="*.rs" | grep -v test`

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

## 技术栈关键事实（避免重复踩坑）

- **存储引擎是 PaxBackend**（PAX 列存），bitcask 是 PaxBackend 的 L0 热区行缓冲（不是独立 KV 引擎）。
- **WAL 唯一在分布式入口**（`GroupCommitWal`，默认 1ms 窗口可配）；引擎层无 WAL（`pax_wal` 已删）。
- **攒批窗口默认 1ms**（不是 30~50ms，那是臆想）。
- **SM9 两认证面不可混**：用户会话（`sm9_auth_middleware`，跳过每请求配对）vs 节点 Raft（`node_auth`，每消息配对，默认关）。
- 权限闸门最终位置 = `RemoteShardBackend::leader_dml` 开头（WAL/Raft 之前）。
- 错误消息多语言政策见 [`docs/i18n-design.md`](docs/i18n-design.md)（错误码 + 英文源码 + zh_CN 目录）。

## ★ 构建产物（target/）治理纪律（2026-10-08 立）

**先分清：target 目录 = 编译产物 = 源码+工具链+feature 组合的确定函数，删了可精确再生；测试记忆不在这里**（fuzz 语料/崩溃样本、mutants 存活报告、回归测试才是积累，清 target 不影响继续挖 bug）。

- **一次性 target 外置 E 盘**（E: 余量 400G+，F: 常紧张）：fuzz 插桩、mutants scratch、隔离测试一律用独立 `CARGO_TARGET_DIR`（如 `E:\pks-fuzz-target`），用完即删；包装脚本 `scripts/fuzz_e_drive.sh` 已内置此约定。
- **每项目集中单一主 target**（ pks-db = `D:\pks-cache\pks-db\target`，见 `.cargo/config.toml`），集中≠自动回收：每 ~30 天 `cargo sweep --time 30` 或删过期子目录 GC 一次。
- **删 target 前双查**（防打断同事构建）：`tasklist` 查 cargo/rustc 连续两次（间隔 ≥10s，背靠背构建会造成秒级假空窗）+ 待删目录 30 分钟无写入；aptitude 拿不准归属的共享 target（如 `F:\datachain\pks-iso-target`，140G）宁留到深夜再清。
- **mutants 完整链路 = 跑 → 存活变异报告落仓库 → 删 scratch**：先出报告再清，别把 `mutants-*-out` 结果目录当垃圾删。
- **勿动**：`F:\rust\cargo`（CARGO_HOME 注册表，构建中在读）、`F:\rust\rustup`（工具链，stable/nightly 均活跃）。
- 上游 target GC（rust-lang/cargo#5026）自 2018 开放至今未合入，无时间表——机器侧纪律就是我们的解。

## ★ 文档↔代码一致性门禁（2026-10-08 立）

- **双触发点（本机快 + CI 兜底，缺一不可）**：
  - 本机 pre-commit：`bash scripts/check-doc-links.sh` 已与铁律 28 串联挂在 `.git/hooks/pre-commit`（漏装/新克隆时重跑 `powershell -File scripts/install-pre-commit.ps1`，幂等追加不覆盖）；
  - **CI 强制**：`.github/workflows/doc-link-guard.yml` 在 push/PR 上跑同一脚本，漏装钩子、`--no-verify`、全新克隆三条绕过路径全部封死——**以 CI 红为准，钩子只是提前反馈**。workflow 与 plan41-wiring-guard 同模式（`::error::` 注记、5min、blocking）。
- **查什么（三 pass）**：pass1 反引号/链接源码引用悬空；pass2 正文裸引用（剥 fenced code/链接目标后扫根 src 前缀的裸路径——文件名与链接文字是三种独立形态，2026-10-08 各抓出一批）；pass3 计数声称回归（挂载点 14/适配器 18/crate 31 与代码事实对拍——口径：挂载点=数据流方法数，trait 的 name/mutates_result/is_leader/leader_addr 四个元方法不算；此前 13→14、16→18、29→31 三次滞后均系无门禁裸奔）。
- **门禁自身要杀虫**：扫描器恒空=可疑（awk 语法错被 2>/dev/null 吞掉曾让 pass3 静默恒过，`exp` 是 awk 保留函数名不能作变量——2026-10-08 实锤）；内置 claims-selftest 注入 99/99/99 应产出 3 条举报，不足 3 条报 SELFCHECK-FAIL exit=2。
- **快照区豁免**（脚本内置判定，逐条豁免=造假）：`docs/plans/`、`docs/audit/`、`docs/audit-reports/`、`docs/reports/`、`docs/codeview/`、`docs/patents/`、`docs/review/`、`docs/research/`、`docs/archive/`、`docs/code-quality/`、DSQP_ALIGNMENT_*、ROADMAP1.md、safegcd-design、**文件名带 YYYYMMDD 的设计/评审文档**（时点记录，引用按写作时点判，勿改）。新豁免只走 EXEMPT 数组 + 理由注记。
- **改动飞地时同步**：拆目录/搬 crate 后跑一次脚本，按报错补 `map_old_to_new` 一行映射（脚本头部有维护时机说明）；脚本自检两段（-e 恒真/恒假探针）先于扫描，报 SELFCHECK-FAIL=环境问题不是文档问题。
- **杀过虫**：注入 `rls_gone.rs` 假引用，脚本 exit=1 抓出（2026-10-08 验证）。
