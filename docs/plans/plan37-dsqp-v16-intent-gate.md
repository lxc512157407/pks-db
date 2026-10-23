# Plan 37：DSQP v1.6 意图闸门落地（meta.why / pending_confirmation / admin 策略面）

> **状态**：✅ 已完成（S0-S6 全绿，2026-08-27 收官；各阶段标记见 §5）
> **规范依据**：`docs/dsqp.md` v1.6（2026-08-25 定稿，commit 966a24c3 入库）——§10.3.16 意图闸门、§10.3.5 admin 通道、DC-1（ADR-034）、ADR-010 分页、变更日志 :1843；**另含 2026-08-26 工作树未提交的 ADR-039 确认链安全加固修订**（dsqp.md:2318-2360：指纹含 meta.why / 原子消费 / 主体作用域 / TOCTOU 临界区 / 幂等作用域键 / token 生命周期审计——已并入本计划，行号按工作树口径）
> **来源**：`docs/reports/20260825-todo.md` §0.6 v1.6 跟进清单 #1-#5
> **前置**：plan34 拆分已闭合（feature 转发修复 1ab73d49）；registry 已申报 v1.6 版本号（未申报意图闸门能力）
> **预计周期**：10.5~13.5 个工作日（S0-S6 七阶段；2026-08-26 拍板后扩权：admin 协议通道 +1 天、response_format +2 天、ADR-039 加固 +1 天；同日复核补 internal call 整链预检 +0.5 天）
> **收官记录（2026-08-27）**：S1 闸门核心（16 单测）；S2 DC-1 物理删除 + 全量切闸；S3 admin 双通道（15 测）；S4 审计扩展 + 分页 legacy 拒绝 + response_format 校验 + arrow 编码（payload_formats feature 门控，5 验收测）+ rows_affected 口径统一 + actuate notification 枚举；S5 IntentDefenseHook（6 测）+ 随修两处真实缺口：`__pks_intent_policy` 漏 SYSTEM_TABLES 白名单（pks-protocol/system_tables.rs）、Json 列 bitcask V3 往返退化 String 的读取兼容（intent_gate/policy.rs load_from_table）；S6 registry 申报收割（intent_gate/pending_confirmation/meta_intent/admin_protocol/intent_defense + 条件 payload_formats）+ dsqp.md response_format 落章 + 全量回归绿（plan37 17 + admin 17 + s5 6 + arrow 5 + actuate 35 + mcp-sdk 6）。
>
> **上帝视角三轮审计与补全（2026-08-27 续，三次追加提交）**：
> ① `825745f8` 三缺陷修复——策略写入即丢（set 走 bitcask ensure_namespace 只建热区，独立 store 回源 scan 静默 None；同 store 缓存命中造成测试假绿）/ IntentDefenseHook 死代码（零构造点）→ 接线 build_hook_registry 链尾 + 主闸门补 enforce 档非毁灭写 L1（防线拦"enforce 表一切写缺戳"会误拦普通 Insert）/ MCP response_format 断链（apply_dsqp_v15_fields 不透传）。e2e 3 测锚定。
> ② `9d07ba74` v1.6 收尾六项——token 生命周期审计入链（原 audit:None 全落 debug 日志）/ L3 verify 档 StaticTicketVerifier（五维校验）/ internal call 整链预检 + meta 透传（saga/serial/parallel 三处）/ rows_affected 响应统一（columnar_write 残留）/ x- 扩展点（flatten 收集）/ HTTP 同源核实 + admin disabled 码对齐。
> ③ `ec95d9a5` 收尾验证三件 + 两个真 bug——**确认重放链路断链**（delete.rs:61 二次空 filters 检查无持戳豁免，token 消费成功后永远 error；S1 组件单测从未走通 e2e 链路）/ **整链预检判据错误**（用放行戳判据但外层 Saga 永不持戳，带 why 也被拒；改「外层 meta.why 匹配」）/ verify 档 Missing 被吞（缺凭据静默进 pending）。补：token 审计落表断言 + 整链预检专测 + verify 档生产接线（approval_mode 策略字段 + IntentGate 双 verifier + admin set/revoke/list_approval_ticket 工单动作 + e2e 全生命周期，tests/v16_finalization_tests.rs 4 测）。
> **最终状态**：v1.6 变更日志 20 项全部有实现 + 专测 + e2e 语义验证；无已知缺位（验证档工单仓为内存 DashMap，跨重启不持久——与 spec「标准只定接口语义」一致，生产接外部工单系统时实现同 trait 替换）。

---

## 1. 目标与非目标

**目标**：把 v1.6 规范定稿、代码未跟的能力**全量**落地（2026-08-26 拍板：不留尾巴——无单独立项、无缓立项）——
1. **意图闸门**（§10.3.16）：`meta` 容器 → L1 标签匹配 → L2 影响预计算（`pending_confirmation` + `confirm_token`）→ L3 审批；observe/enforce 治理档位；TOCTOU 复核；幂等 × pending 三规则。**含 ADR-039 确认链加固**：token 指纹含 `meta.why` 原值、一次性原子 test-and-set、主体作用域隔离（token / 幂等键 / 审批消费三处）、TOCTOU 复核+执行临界区、token 生命周期审计事件。
2. **DC-1 物理删除**：顶层 `confirm` 字段、`CONFIRM_REQUIRED` 错误码、`confirm_required`/`confirm_token` 错误通道字段全部删除，不留兼容读取尾巴。
3. **admin 面双通道**：MCP 工具动作（create_table 增 `security_policy`；4 个策略动作 get/set_intent_policy、add/revoke_intent_label）**与 `DsqpOperation::Admin` 协议通道**（spec §10.3.5 `{"operation":"admin","action":...}`，`admin_enabled` 默认 false 门控双入口）——两入口一实现。
4. **审计扩展**：审计记录增 `meta.why`/`meta.approval` 原值 + `intent_match_result` + token 生命周期事件（issued/consumed/invalidated，ADR-039）。
5. **`response_format` 载荷协商（json/arrow）**：变更日志 :1843 捆绑项，随本计划 S4 收口（拍板：不单独立项）。
6. **分页唯一口径 + 协议硬债小项**：legacy limit/offset 物理删除；rows_affected 统一 / 聚合唯一对象格式 / OPERATION_NOT_SUPPORTED 统一 / `x-` 扩展点 / actuate 补 notification。

**非目标**（显式排除，防范围蔓延）：
- HTTP admin API 的 `X-Admin-Key` 确认流（roles.rs/users.rs）——非 DSQP 协议通道，DC-1 不辖。
- plan24 P0b JWT/JWKS Token 面——认证 token ≠ 操作确认 token，正交且互不阻塞。
- i18n zh_CN 目录补录——DsqpErrorCode 消息今天就不在目录（内联英文），维持现状惯例，plan25 S4 尾巴统一处理。
- MCP 之外的新入口（gRPC/FFI）的 meta 透传——serde 字段自动生效，但不做专门验证矩阵。

---

## 2. 现状锚点（2026-08-26 调研，行号会漂移，引用前重锚）

### 2.1 请求/响应协议层
| 事实 | 锚点 |
|:---|:---|
| `DsqpRequest` 有 `confirm`/`idempotency_key`，**无 `meta`** | `crates/pks-common/src/protocol_types/request.rs:167,170` |
| `DsqpResponse.status` 是自由 String（可装 `pending_confirmation`，无需改类型） | `crates/pks-common/src/protocol_types/response.rs:22` |
| 响应无 `impact`/`confirm_token`/`expires_at` 载体（`data` 是行数组，形状不合） | response.rs:23-58 |
| 幂等缓存**键是裸 `idempotency_key` 字符串，不含主体**（2026-08-26 复核实锤：同函数内 Select 结果缓存已修「跨用户中毒」并显式做主体指纹 `fingerprint_for_subject`，幂等键漏修——不同主体复用同键互相命中对方响应）；消费语义为 get+insert 两步（源码注释自认非严格原子）；缓存挂 DsqpExecutor 进程内一份，分布式转发是存储级行转发**不带 idempotency_key** → 跨网关节点幂等本就失效（存量限制） | `crates/pks-protocol/src/idempotency_cache.rs:55-58,99-122`；`pks-executor/src/dispatch.rs:283-288`（裸键）vs `:318-330`（同函数结果缓存主体隔离）；`crates/pks-distributed/src/grpc_node_client.rs:131-139` |
| 分页：wire 层仍 `Pagination{limit,offset}`；page/page_size 只在 MCP 工具层翻译 | `types.rs:10-15`、`pks-mcp/src/server/tools.rs:337-364`（legacy limit/offset 仍收 :345-351） |
| `response_format`：spec 仅变更日志一句（:1843），无字段细则；代码零命中；pks-common 无 arrow 依赖 | grep 全仓实证（2026-08-26） |
| `intent.rs` 是 Plan 5 占位桩（QueryIntent 空壳） | `crates/pks-executor/src/intent.rs:1-10` |

### 2.2 现行 confirm 流（DC-1 删除对象）
| 事实 | 锚点 |
|:---|:---|
| 通用危险操作闸（Actuate/Backup/Restore/DropView/VectorCompact/DedupVector；`confirm ∈ yes/true/confirm/1`） | `pks-executor/src/dispatch.rs:426-474`（调用点 :136-138，在 sandbox/authorize 之前） |
| drop_table 单独闸（`confirm == "force"`，语义与上处不一致；响应带 `total: row_count`——L2 影响摘要的雏形） | `pks-executor/src/paper_ops/drop_table.rs:19-76`（row_count 来自 `storage.count` :48） |
| delete 无 filters：**直接拒绝**（v1.6 改判毁灭性走闸门，行为变更见 §4） | `pks-executor/src/delete.rs:38-53` |
| actuate 白名单配置存在但**死配置**（非空即告警 "尚未接入运行时"） | `pks-config/src/subconfigs.rs:164-165`、`pks-engine/src/engine_config.rs:323-327` |
| ConfirmRequired 全量引用：生产 5 处 + 测试 ~10 文件（迁移清单见 S2） | `response_error_code.rs:31,73,93,145`、dispatch.rs:464、drop_table.rs:62；tests: dispatch_tests/dispatch_boundary/executor_drop_table/executor_dispatch/actuate/audit_fix_verification/dispatch_route/executor_dispatch_coverage_supplement |
| MCP actuate 路径独立读 `args.confirm`（不走 DsqpRequest.confirm） | `pks-mcp/src/server/tools.rs:110-149` |

### 2.3 挂载与审计（插件优先约束的落点）
| 事实 | 锚点 |
|:---|:---|
| `before_gate` 只能 `ShortCircuit(PksResult<()>)`——**无法携带 pending 响应/impact 摘要**；`HookCtx` 只有 per-row 上下文（table/key/values），无请求级 meta | `crates/pks-hooks/src/lib.rs:117-123,62-84,188` |
| 权限闸门终位 = `RemoteShardBackend::leader_dml` 开头（WAL/Raft 前，单决策点，follower 永不见被拦写入） | `crates/pks-distributed/src/remote_backend.rs:705,727-736`；`docs/architecture.md:706` |
| 非分布式路径的 executor 侧闸门（现 confirm 闸所在层） | `pks-executor/src/dispatch.rs:148-167` |
| 审计记录有 **`extend: Option<Value>` JSON 兜底槽**（`on_behalf_of` 先例）——意图字段零 schema 变更落点 | `pks-executor/src/audit/audit_log.rs:70-73`；先例 `adapters.rs:820-829` |
| 审计写线 `agent_id` 现状混写：executor 默认路径**硬编码 `"mcp-agent"`**（归因缺失但不可冒充）；distributed 钩子路径才用 `principal.id`；访问线 `extract_agent_id` 从**未验签** Authorization 头提取（可冒充，仅认证前访问记录用）。主体口径唯一正脉 = task-local `principal_ctx`（设值点全在认证后，授权面只认它） | `dispatch_post.rs:311-312`（mcp-agent）、`adapters.rs:792-796`、`crates/pks-mcp/src/http.rs:78-90`、`crates/pks-common/src/principal_ctx.rs:30-57`、`dispatch_guard.rs:113-115` |
| 审计链 SM3（crypto-gm 关时 SHA-256 回退） | audit_log.rs:994-1010 |
| 钩子注册链（Authz→Ownership→Freshness→Audit…，注册序即执行序，首个 ShortCircuit 后面的钩子不跑） | `pks-engine/src/lib.rs:1216-1224`、`pks-hooks/src/lib.rs:313-320` |

### 2.4 admin 通道与系统表
| 事实 | 锚点 |
|:---|
| **`DsqpOperation::Admin` 不存在**；spec 的 admin 通道纯文档；MCP `admin` 工具只有 backup/restore 两动作 | `pks-common/src/protocol_types/operation.rs:70-194`；`pks-mcp/src/server/tools_admin.rs:198-233` |
| `admin_enabled` 配置零代码命中（spec §10.3.5 的默认禁用未实现） | docs/dsqp.md:2064-2074 vs grep 全仓零命中 |
| create_table = MCP 工具（tools_admin.rs:18-144），EntityDef **无表级元数据槽**，security_policy 无处挂 | `pks-common/src/entity/entity_def.rs:7-16` |
| 系统表建表惯例：`SYS_* 常量 + *_entity_def() + ensure_*_table`（storage-direct 建，绕过 create_table 防递归） | `pks-executor/src/audit/audit_table.rs:35,67-207`；`pks-auth/src/identity_group.rs:253-273` |
| 系统表白名单 + 敏感表分级拒写 | `pks-protocol/src/system_tables.rs:55-72`、`validate.rs:33-62` |
| 超管 DML 系统表先例（identity_links） | `pks-auth/src/identity_group.rs:280-307` |

### 2.5 错误码机制
加一个码 = response_error_code.rs 四处机械编辑（variant / as_str / from_str / retryable）。现状：`NotSupported`("NOT_SUPPORTED") 与 `OperationNotSupported`("OPERATION_NOT_SUPPORTED") **并存**（v1.6 统一为后者，前者列入删除）。

---

## 3. 架构决策

**D1 闸门位置：主闸门在 executor dispatch（协议层），不是 PksHook before_gate。**
理由：`pending_confirmation` 是协议响应状态（带 impact 摘要 + token），`GateAction::ShortCircuit` 只能装 `Err(PksError)`，HookCtx 无请求级 meta——纯 before_gate 无法表达。落点 = 现 `check_dangerous_confirm` 的位置（dispatch.rs:136-138，sandbox/authorize 之前、WAL 之前），天然继承「单决策点、follower 永不见被拦写入」的性质。
**插件优先 PR-check 答复**：横切逻辑不散写主路径——三层判定做成独立组件 `IntentGate`（策略仓 + token 仓 + 审批器 + 影响估算，全在 `pks-executor/src/intent_gate/` 模块，零主路径 import 具体类型）；另在 S5 加 `IntentDefenseHook`（before_gate 防线钩子）：enforce 档表的写入若缺「意图放行戳」（task-local，主闸门通过后盖章）即拦——防 SQL 路径/内部写入绕过 dispatch 闸，满足 architecture.md §3.6 的挂载规范。

**D2 策略存储：新系统表 `__pks_intent_policy`，不扩 EntityDef。**
EntityDef 无元数据槽且会泄进所有 schema dump/ER 端点；系统表走 ensure_* 惯例（storage-direct 建），列：`table_name`(PK) / `policy`(JSON: intent_labels[]+approval_required+row_threshold+governance_mode) / `updated_at` / `updated_by`。注册进 `SYSTEM_TABLES` + `CREDENTIAL_SENSITIVE_TABLES`（用户 DML 全拒，仅 admin 动作以超管/storage-direct 写）。

**D3 confirm_token 仓：进程内 `ConfirmTokenRegistry`（moka TTL，仿 IdempotencyCache），按 ADR-039 加固。**
token = 随机前缀 + SM3(操作全值指纹)。指纹公式按 spec :2318：`operation` / `table` / `filters`·`action`·`params` **全值** + **`meta.why` 原值**（确认期间不得换标签）+ `estimated_rows` + `issued_at`——键名递归排序 + 标准 JSON 序列化、值参与哈希；crypto-gm 关时 SHA-256，与审计链同款回退。TTL 默认 5 分钟可配。**一次性消费 = 原子 test-and-set**（并发确认恰好一个成功，败者记 `invalidated` 审计事件，失效原因「并发竞争败者」）。**主体作用域**：token 的发放/消费/作废按承载层认证主体（principal 注入口径）隔离——跨主体呈现的 token 必拒 `CONFIRM_INVALID`；无认证部署主体取常量，隔离自然退化。spec「失效对部署内全部实例生效」在单机/leader 本地判定下自然满足；多节点共享留待 Raft 复制期（登记为已知限制，与幂等缓存同语义）。

**D4 毁灭性判定（机制而非名单，按规范）**：`delete + filters:{}` / admin `drop_table` / `restore` / actuate 白名单条目 `destructive` 标记 / drop_view+vector_compact+dedup_vector+backup（沿用现行危险集，全部改走闸门）。actuate 白名单配置本次**接线**（清死配置债）：`actuate_whitelist`（现有）作允许清单 + 新 `actuate_destructive`（子集，标记毁灭性）。

**D5 admin 面形态：MCP 工具 + `DsqpOperation::Admin` 协议通道双面全做（2026-08-26 拍板：不留尾巴）。**
spec §10.3.5 的 admin 本就是协议操作（`{"operation":"admin","action":"backup|restore|create_table|drop_table|…"}`），只做 MCP 面等于规范缺口。实现走「**两入口一实现**」：动作实现层独立（动作校验 / 超管校验 / 审计），MCP tools_admin 与协议 dispatch 分派到同一层，防两套语义漂移。`admin_enabled` 配置（默认 false）**门控两个入口**——spec §10.3.5 是能力级默认禁用，非仅协议语法；未启用时协议 Admin 操作 → `OPERATION_NOT_SUPPORTED`（能力不存在语义；spec 未明定错误码，计划内声明）+ 审计照记。注意这使现有 MCP admin 工具族默认不可用（行为变更 #6，§4）。

**D6 分页收尾：MCP 层物理删 legacy limit/offset 参数（tools.rs:345-351），wire 层 Pagination 加 page/page_size serde 别名（内部仍 limit/offset）。**
watch 的 `since`、memory/graph 的 `top_k` **不是分页**（时间游标/Top-K 语义），不动，计划内声明偏差。响应面 page/page_size/has_more/total 已达标（dispatch_post.rs:357-361）。

**D7 不设 cargo feature，默认启用。**
协议层能力（与幂等/分页同级）；无策略表 + 非毁灭操作 = 一次枚举匹配即过，零配置零成本。security feature 若默认关会烂（见 crypto-gm 教训）。registry features 申报在 S6 全绿后才加（防虚报，延续 966a24c3 申报纪律）。

**D8 无策略表的默认语义 = observe 档（2026-08-26 拍板确认，§8-4）。**
表无 security_policy → L1 观察（不匹配不拦）→ L2 照常 pending 确认 → 审计 `intent_match_result: "observed"`。此为规范默认，同时是 §4 行为变更表第 3 行的依据；需收紧的表走 set_intent_policy 单表 enforce，无全局开关尾巴。

---

## 4. 行为变更明示（DC-1 拍板已含，此处留档）

| # | 操作 | v1.5 行为 | v1.6 行为 |
|:---|:---|:---|:---|
| 1 | actuate/backup/restore/drop_view/vector_compact/dedup_vector | `confirm:"yes"` 即执行 | 缺 `meta.why` → `META_WHY_REQUIRED`；L2 → `pending_confirmation` + token 重发 |
| 2 | drop_table（有数据） | `confirm:"force"` 即执行 | 同上（force 通道删除） |
| 3 | **delete 无 filters** | **直接拒绝**（"not allowed"） | 毁灭性 → 走闸门：meta.why + pending 确认后**可执行全表删除**（观察档）或拦（enforce 档无匹配标签） |
| 4 | MCP 客户端传 legacy `limit`/`offset` 参数 | 接受 | 拒绝（`INVALID_REQUEST`，提示改 page/page_size） |
| 5 | 错误面 | `CONFIRM_REQUIRED`(retryable=true)、`NOT_SUPPORTED` 并存 | 物理删除；`OPERATION_NOT_SUPPORTED` 统一 |
| 6 | MCP admin 工具族（backup/restore/create_table 等） | 超管鉴权即过，无能力开关 | 需 `admin_enabled: true`（spec §10.3.5 能力级默认禁用；协议 Admin 通道同门同拒） |
| 7 | 并发确认 / 跨主体复用（ADR-039） | 无 token / 无主体作用域概念 | 同 token 并发确认恰好一个成功；跨主体 token 与他人已批工单消费必拒；幂等缓存作用域键 = 认证主体 + `idempotency_key`（跨主体同键互不可见） |

第 3 行是语义升级不是回归：规范把「无过滤删除」从一刀切禁止改为「意图声明 + 影响确认 + 审计」治理。第 6/7 行是 2026-08-26 拍板扩权引入的变更（admin 能力级门控 / ADR-039 主体作用域）。S2 验收门必含第 3 行的对拍测试，S3/S4 验收门分别覆盖第 6/7 行。

---

## 5. 阶段分解（依赖序 S0→S1→S2→{S3,S4 并行}→S5→S6）

### S0 协议类型地基（~0.5 天）✅ 2026-08-26 完成
- ✅ `request.rs`：加 `meta: Option<RequestMeta>`（`RequestMeta{why, note, approval, confirm_token}`）+ `is_valid_why_label()`（`^[a-z][a-z0-9_]*$`）+ `response_format: Option<String>`（S4 消费）。**confirm 字段未删——时序修正**：其读者（dispatch.rs:449 / drop_table.rs:49 / MCP tools.rs:541 转发）S0 删除即断链，改打 DC-1 墓碑注释，S2 与读者同批死（与「MCP actuate args.confirm S2 改流」同步）。
- ⏭ **时序修正 2**：响应载体字段（`impact`/`confirm_token`/`expires_at`）从 S0 挪至 **S1 开场**——`DsqpResponse` 全仓 ~200 处字面量构造（编译器强制逐处补字段），不属「0.5 天地基」的可吞 churn；与 `pending_confirmation` 构造器（集中迁移点）同批做。
- ✅ `response_error_code.rs`：加 `MetaWhyRequired`/`IntentMismatch`/`ApprovalRequired`/`ConfirmInvalid`（四编辑齐；均不进 retryable 集 = retryable false）。删 `NotSupported` 死变体（定义处外全仓零引用实证，物理删除零迁移）——**OPERATION_NOT_SUPPORTED 统一完成**（变更日志 :1843 硬债项之一在本阶段提前收口）。ConfirmRequired 保留（S2 删）。
- ✅ `Pagination::from_page(page, page_size)` 构造器（types.rs；wire 字段仍 limit/offset，page 语义由 MCP/协议层翻译）。
- ✅ `intent.rs` Plan 5 占位桩删除（防死代码冒充；连带清 pks-executor lib.rs `pub mod`/再导出 + root src/executor/mod.rs 转发 shim 两处引用）。
- ✅ 单测 4 个（request.rs `v16_tests`：meta 往返 / wire 兼容 / why 校验全分支 / response_format 透传）。
- **验收门 ✅**：全工作区 632 crate `cargo check --lib` 绿（CARGO_TARGET_DIR 独立目录，同事编译窗口未打断）；pks-common lib 测试 247/247 绿；既有响应 wire 零变化（wire 兼容用例实证）。

### S1 意图闸门核心（~3.5-4.5 天，本 plan 主菜；含 ADR-039 加固 + internal call 预检）
新模块 `crates/pks-executor/src/intent_gate/`：
- `policy.rs`：`IntentPolicy` 类型 + `__pks_intent_policy` ensure/读写（storage-direct 惯例）；`IntentPolicyStore`（内存缓存 + 系统表回源）。
- `tokens.rs`：`ConfirmTokenRegistry`（D3：指纹含 `meta.why` 原值 / 原子 test-and-set / 主体作用域隔离 / TTL）。
- `approval.rs`：`ApprovalVerifier` trait（`verify(credential, scope, rows, consumer_principal) -> Result`——校验输入含消费主体，他人已批工单跨主体消费必拒，ADR-039）+ `RecordOnlyVerifier`（默认档：格式校验+审计留痕）。
- `impact.rs`：`estimate_impact(op, table, filters) -> Impact{estimated_rows, reversibility, delete_mode}`——delete 复用 select 过滤路径计数，drop_table 用 `storage.count`（现成 :48）。
- `gate.rs`：`IntentGate::check(req, policy) -> GateOutcome{Pass, Pending{impact, token, expires_at}, Reject(DsqpErrorCode, msg)}` 三层编排 + TOCTOU `recheck(actual, snapshot, tolerance)`。
- **ADR-039 主体作用域贯通**：principal **必须取 task-local `principal_ctx::current()`**（认证绑定，授权面同款正脉；无认证部署自然退化为匿名/常量）——**禁用 `extract_agent_id` 作作用域键**（未验签自报，http.rs:78-90，用它隔离可被冒充击穿）。token 仓 / 幂等缓存 / 审批消费三处按主体隔离；幂等缓存键改复合键（主体 + `idempotency_key`）——**修存量缺陷**（裸键跨主体互见，见 §2.1 锚点），同时是行为变更 §4 行 7，老客户端同键跨主体复用从此互不可见。
- **internal call 整链预检（ADR-039，2026-08-26 补）**：pipeline/saga/batch 的内层步骤请求今日以 `..Default::default()` 构造、**顶层字段（confirm/meta/idempotency_key）一概不透传**（`pipeline/pipeline_serial.rs:178-185`、`pipeline/saga_ops.rs:180/274`、`state.rs:1054/1139/1191`）——闸门若在 dispatch 内层逐条判定，内层危险 op（如 saga 补偿 Delete、batch 内 DropTable）会拿不到外层声明而被拒或误发 token。落法：`execute()` 外层对 Saga/Pipeline/Batch 操作**先展开步骤集做整链预检**，token 永远只发在外层请求；`build_step_request` 同批补 meta 透传。B 组连带（drop 级联清理/restore 内部覆盖/actuate 日志表 storage-direct）维持「外层单确认覆盖整链」语义，计划内豁免。
- **TOCTOU 临界区**：复核与执行构成不可分割临界区（spec :2327「同事务或等价串行化」）——复用 executor 同表写路径串行化（写锁/批次互斥），容差只覆盖自然漂移、不覆盖主动竞速。
- dispatch 接线：`execute_dispatch` 在现 confirm 检查处先查策略——**仅策略表走新闸**（无策略表维持旧行为，S1 零默认影响）。
- 幂等 × pending 三规则：`IdempotencyCache` 增 pending 响应缓存态（同键重发同 token；确认后键消费；token 缺失/不符 → `CONFIRM_INVALID`；缓存 TTL 与 token TTL 一致）。
- **验收门**：单测覆盖三层 + TOCTOU 三分支 + token 指纹绑定（篡改任一字段**或换 `meta.why`** → CONFIRM_INVALID）+ TTL 过期 + 一次性消费**（并发原子 test-and-set 恰好一个成功）** + 主体作用域（跨主体 token / 跨主体幂等键必拒、无认证常量退化）+ **internal call 整链预检（saga/pipeline/batch 内层危险 op 不误发 token、走外层确认）**；`cargo check --lib` 绿。

### S2 DC-1 物理删除 + 全量切闸（~1-1.5 天）
- dispatch.rs:426-474 `check_dangerous_confirm` 与 drop_table.rs:19-76 force 闸**整体删除**，危险集（§3 D4）全走 IntentGate。
- `response_error_code.rs` 删 `ConfirmRequired` 四处 + `request.rs` confirm 残留清理 + MCP tools.rs:110-149 args.confirm 改 meta 流。
- 测试迁移 ~10 文件（§2.2 清单）：confirm 断言 → meta.why + pending + token 重放三段式。
- **验收门**：`grep -rn "CONFIRM_REQUIRED\|confirm_required" crates/ src/` 零命中（收割式 grep 门，防复活）；§4 行为变更 5 条对拍测试全绿。

### S3 admin 策略面（双通道，~2-2.5 天，可与 S4 并行）
- **动作实现层独立**（两入口一实现，D5）：动作校验 / 超管校验（沿用 AdminGate/Principal 链）/ 审计收口一层，MCP 与协议分派共用。
- `tools_admin.rs`：create_table 收可选 `security_policy` → 写 `__pks_intent_policy`（建表即颁策略）；admin 工具加 4 动作 get/set_intent_policy、add/revoke_intent_label。
- **协议面**：`DsqpOperation::Admin` variant（operation.rs）+ dispatch 分派（带 `action` 字段路由到动作实现层）；`admin_enabled` 配置（pks-config subconfigs + engine_config 接线，默认 false）门控双入口，未启用 → `OPERATION_NOT_SUPPORTED` + 审计照记（行为变更 #6）。
- 标签晋升防蠕变：临时标签强制 TTL（默认 7 天）+ 每表上限 20，超限 fail-closed `INTENT_MISMATCH`；人工转正 = set_intent_policy（全量审计入链，`extend` 记 old/new policy）。
- `system_tables.rs`/`validate.rs` 注册新表 + 拒用户 DML。
- actuate 白名单接线（D4）：清 engine_config.rs:323-327 死配置告警。
- **验收门**：4 动作**双入口**往返结果一致 + 审计链含策略变更记录 + 无策略 DML 拒绝 + `admin_enabled=false` 双入口全拒 / `=true` 全通对拍。

### S4 审计扩展 + 分页收尾 + response_format + 硬债小项（~2.5-3 天，可与 S3 并行）
- 审计：`AuditInput.extend` 写 `{meta_why, meta_approval, intent_match_result: matched|observed|blocked}`（on_behalf_of 先例，零 schema 变更）+ **token 生命周期事件**（issued/consumed/invalidated 各记一条：主体、指纹摘要、失效原因=过期/指纹不符/跨主体/并发竞争败者——ADR-039 :2357）+ **executor 写线 agent_id 修正**：`"mcp-agent"` 常量改 `principal_ctx::current()` 取主体（无认证退化为常量，与 distributed 钩子路径 `adapters.rs:792-796` 对齐——token 生命周期事件若挂常量则归因全失，ADR-039 主体口径要求）。
- 分页：MCP 层删 legacy limit/offset 收参（tools.rs:345-351）→ `INVALID_REQUEST` + suggestion；Pagination serde 别名落地。
- **response_format 载荷协商（json/arrow）**（2026-08-26 拍板并入，不单独立项）：
  - spec 空白声明：变更日志 :1843 仅一句、无字段细则（已核实 grep 全 spec 仅 1 命中）；按下列缺省设计实现，**S6 落账时回写 dsqp.md 补充字段语义**（防 spec 与实现漂移）。
  - 请求 `response_format: Option<String>`（S0 已加类型）：`None|"json"` = 现行为（wire 零变化）；`"arrow"` = `data` 仍发 JSON 明细之外的路径不引入——**data 改由 `data_arrow`（base64(Arrow IPC stream)，skip_serializing_if None）承载**，同响应回显 `response_format: "arrow"`；非法值 → `INVALID_REQUEST`。
  - 编码实现放响应组装层（dispatch_post.rs）：pks-common 仅加载体字段，**不引 arrow 依赖**（协议 crate 依赖面保持薄）；arrow-rs 从 workspace 已有版本取（pks-datafusion 依赖树已有，无新外部依赖）。
  - 覆盖面（防尾巴）：select/aggregate 两读路径支持 arrow；写响应（变更类）数据量小维持 json；watch SSE 不改（流式语义另行）。
- 硬债小项（变更日志 :1843 收口，逐项登记）：
  - `rows_affected` 统一（insert.rs 等旧写法 deleted/inserted/updated/affected → 全仓收敛，含测试断言）。
  - 聚合响应唯一对象格式（`aggregate.aggregates` function/field/alias）——先盘点现有形状再改（若有消费方迁移）。
  - actuate target 补 `notification` 枚举（spec :793 target 轴 vs 代码 ActionType 轴——对齐 target 枚举 device/service/notification/internal）。
  - `x-` 扩展点：注册约定（未知 `x-` 键容忍不报错），小改。
- **验收门**：分页 legacy 拒绝测试；rows_affected 全仓 grep 单一口径；arrow 往返测试（构造行集 → arrow 编码 → 解码还原相等）+ json 默认 wire 零变化 serde 对拍 + 非法值拒。

### S5 防线钩子（~0.5 天，可选加固但强烈建议）
- `IntentDefenseHook`（pks-engine hooks/adapters.rs，before_gate）：enforce 档表的写操作缺 task-local 意图放行戳 → `PermissionDenied`（fail-closed）。放行戳由 S1 主闸门通过后盖章（principal_ctx 同款 task-local 惯例）。
- 注册序：Authz 之后（放行戳检查需认证先行）。
- **验收门**：SQL 路径直写 enforce 表被拦的测试；正常 DSQP 路径零干扰。

### S6 申报 + 测试矩阵补全 + 收官（~0.5-1 天）
- registry.rs features 加 `intent_gate`/`pending_confirmation`/`meta_intent`/`admin_protocol`/`payload_formats`（**全绿后才加**，防虚报）。
- **spec 回写**：response_format 字段语义补进 dsqp.md（S4 的缺省设计落章，消除 spec 空白）；`admin_enabled=false` 时错误码（OPERATION_NOT_SUPPORTED）声明补注。
- 分布式面验证：闸门在 leader_dml 前单决策点，follower 无感（架构性质测试或文档声明）。
- 全量回归：分模块 `--test-threads=2`（禁全量 lib 纪律）；CI 三 job（failpoints/mcp-sdk/默认）绿。
- 落账：本 plan 状态头更新 + `docs/reports/20260825-todo.md` §0.6 处置标记。

---

## 6. 测试矩阵（S6 汇总，各阶段内嵌）

| 域 | 用例 |
|:---|:---|
| L1 标签 | 缺 why → META_WHY_REQUIRED；不匹配 enforce → INTENT_MISMATCH；observe → 放行+warnings+审计 observed |
| L2 确认 | pending 响应形状（impact/token/expires_at）；确认重放成功；指纹绑定（改任一字段**或换 meta.why** → CONFIRM_INVALID）；TTL 过期；一次性消费 |
| ADR-039 | 并发确认原子 test-and-set 恰好一个成功（败者 invalidated 审计）；跨主体 token 必拒；跨主体幂等键互不可见；无认证部署常量退化不破坏 |
| L3 审批 | record-only 放行留痕；verify 档凭据校验/超范围/超行数拒绝；**他人已批工单跨主体消费必拒** |
| TOCTOU | 实际 ≤ 快照放行；≤ 容差（默认 10% 且 ≥1 行）放行+警告审计；超容差拦截+token 作废；临界区内竞速写入被串行化 |
| 幂等 ×3 | pending 态同键同 token；确认后键消费重放结果；已消费缺 token → CONFIRM_INVALID |
| 毁灭判定 | delete 空 filters（新路径）；drop_table/restore/actuate destructive 标记 |
| internal call | saga 补偿/pipeline 内层危险 op 不误发 token（外层整链预检）；batch 内 DropTable 走外层确认 |
| admin | 4 动作**双入口**往返一致；建表即颁策略；标签 TTL/上限 fail-closed；策略变更入审计链；`admin_enabled=false` 双入口全拒 |
| response_format | json 默认 wire 零变化；arrow 编码解码往返相等；非法值 INVALID_REQUEST |
| 物理删除 | grep 门零命中；MCP actuate args.confirm 不再被读 |
| 防线 | SQL 直写 enforce 表被拦（S5） |
| 回归 | §4 行为变更 7 条对拍；分页 legacy 拒绝 |

---

## 7. 风险与回滚

| 风险 | 缓解 |
|:---|:---|
| S2 删 ConfirmRequired 波及 ~10 测试文件 | S1/S2 分阶段：S1 只加不删（无策略表走旧路），S2 一次性切 + 测试同批迁移；编译门每阶段必过 |
| delete 空 filters 从禁止改放行（行为变更 #3） | 规范明定 + 观察档默认 + 对拍测试留档（拍板点 4 已定 observe） |
| token 进程内存储，多节点不共享 | 与幂等缓存同语义（leader 判定）；登记已知限制，Raft 复制期再议 |
| 影响估算成本（delete 大表 count） | 复用 select 过滤路径 + 上限保护（估算超 ABSOLUTE_MAX_LIMIT 直接按超限报数）；drop_table 用现成 storage.count |
| ADR-039 幂等键作用域化（主体+键）破坏既有单键客户端假设 | 无认证部署主体取常量 = 退化旧行为（多数现有用例不受影响）；有认证面属正确性修复（原本跨主体可见就是缺陷）；变更明示 §4 行 7 |
| arrow 编码引 pks-executor→arrow 依赖边 | arrow-rs 走 workspace 统一版本（datafusion 树已有）；仅 executor 响应组装层引，pks-common 零新增 |
| spec 空白（response_format/admin_enabled 错误码）由实现侧缺省设计 | 计划内显式声明缺省（S4/S3）；S6 回写 dsqp.md 消除漂移——不留「实现与规范两张皮」尾巴 |
| 同事 WIP 域冲突（pks-storage/pks-mcp/pks-datafusion） | 动前双查（git status + tasklist）；pks-mcp tools_admin 改动前确认无人在档 |

---

## 8. 拍板记录（2026-08-26 用户拍板：「既然做了就不要留尾巴，不然谁会来收尾」——原 4 拍板点全部闭合，无待决项）

| # | 议题 | 拍板结果 | 对计划的影响 |
|:---|:---|:---|:---|
| 1 | admin 协议通道 | **双面全做**（MCP 工具 + `DsqpOperation::Admin`，两入口一实现，`admin_enabled` 默认 false 门控双入口） | S3 扩为 ~2-2.5 天；行为变更 #6（MCP admin 工具族默认不可用） |
| 2 | legacy 分页参数 | **物理删除**（无 deprecation 过渡窗） | 维持原 S4 设计 |
| 3 | response_format（json/arrow） | **并入本计划 S4**（不单独立项） | S4 扩为 ~2.5-3 天；spec 空白处按 S4 缺省设计 + S6 回写 spec |
| 4 | 无策略表默认档 | **observe**（规范默认） | 维持 D8 |

**周期口径更新**：6~9 天 → **10~13 个工作日**（admin +1 / response_format +2 / ADR-039 加固 +1）。
**范围完整性自查**（防再留尾）：v1.6 变更日志 :1843 逐项对照——意图闸门全组 ✓（S1）、DC-1 物理 deletion ✓（S2）、admin 策略 ✓（S3，双通道）、审计扩展 ✓（S4 含 token 生命周期）、rows_affected/聚合格式/分页/x-/notification/OPERATION_NOT_SUPPORTED 统一 ✓（S4）、response_format ✓（S4）、错误码四新增 ✓（S0）；非目标仅剩三项均已在 §1 声明边界（HTTP admin API 确认流 / JWT 认证面 / i18n 目录——皆非 v1.6 变更日志条目）。

---

## 9. 机器纪律提醒（执行期适用）

- 每阶段收口跑 `cargo check --lib`（CARGO_BUILD_JOBS=4，并行门 + 内存核算）；测试分模块 `--test-threads=2`，禁全量 lib。
- pks-storage/pks-datafusion 是同事活跃域，本 plan 主战场在 pks-executor/pks-common/pks-mcp/pks-protocol/pks-engine hooks——交叉时动前双查。
- 涉及 bench/TPC-H 的验证零项（本 plan 无性能基准），无夜间窗口需求；若 S1 影响估算做性能测试，用单模块 bench 白天可跑。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`ab029e692`（Batch 1 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-executor/src/intent_gate/intent_gate_cov_tests.rs:1`
  - `crates/pks-executor/src/intent_gate/mod.rs:4`
  - `crates/pks-executor/src/intent_gate/stamp.rs:5`
- **登记册 note**：代码实证：`crates/pks-executor/src/intent_gate/{gate,stamp,mod}.rs` 意图闸门模块落地（agent 代码交叉验证核准）
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

