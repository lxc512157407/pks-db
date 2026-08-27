# S1 Pre-existing 失败台账

> Plan34 S6 收尾 + Plan36  nightly 基准前，对 workspace 四域运行时验证暴露的
> 所有失败做根因分类。已修复项见附录 A，
> 本文件仅记录 **pre-existing（待后续专项）** 项。

**清账日期**: 2026-08-25  
**清账人**: ZCode AI  
**基准**: `cargo test --workspace --test-threads=2`（default features）  
**深夜补录**: 2026-08-25 深夜——executor 批量修复收口（附 A 续）+ grpc_e2e 根因改判（§2，机器环境非代码）+ 看门狗修复（benches）

---

## 汇总

| 域 | 文件数 | 失败数 | 根因分类 |
|:---|:---|:---|:---|
| mcp | 1 | 7 | 协议演进过期断言（2026-08-26 已修复，见 §1） |
| distributed | 1 | 3 | ~~Windows 时序假设~~ → 机器环境（防火墙，见 §2 改判） |
| executor | 32 | ~200+ | S23.0 fail-closed auth（深夜已批量收口，见附 A 续） |
| **合计** | **34** | **~210** | — |

（汇总表为 2026-08-25 白天首次清账口径；三域后续全部收口——最新状态见 §1/§2/附 A 续。）

（engine 13+2、config 1、spatial 1 已于 2026-08-25 全部修复并验证，移入附录 A。）

> **2026-08-25 深夜更新**：executor 域 S23.0 批量修复收口（本轮 session 累计 24 个测试文件全绿，
> 三种修复模式：super_admin 包装 / msgid i18n 校准 / 契约校准，明细见附 A 续）；
> grpc_e2e 3 失败**改判为机器环境问题**（Windows 防火墙 Public 拦环回入站，非代码缺陷，见 §2）。
> 剩余 pre-existing 仅 mcp 7。

---

## 1. mcp 域：`mcp_http_core_tests.rs`（7 失败 → 已修复，见附 A 续）

**文件**: `tests/mcp_http_core_tests.rs`  
**失败测试**（2026-08-26 修复，25/25 全绿）:
- `test_post_mcp_with_valid_bearer_token_succeeds`
- `test_post_mcp_with_raw_api_key_succeeds`
- `test_post_mcp_without_api_key_in_dev_mode_succeeds`
- `test_get_mcp_with_valid_session_returns_heartbeat`
- `test_delete_mcp_with_invalid_session_still_succeeds` → 改名 `..._returns_not_found`
- `test_unknown_path_returns_404`
- `test_batch_request_with_mixed_success_and_error`

**根因**（协议演进导致的过期断言，测试侧修复，无生产 bug）:
1. `/dsqp` 端点现为**原生 DSQP-only**（plan24 收割）：JSON-RPC 信封（method 字段）返回
   -32600 指引 /mcp，不再分发——3 个认证测试与批量混合测试改用原生 DSQP body
   （`{"operation":"actuate","action":"list_tables"}` 等轻量只读动作）
2. DELETE 无效 session 语义被 H82 安全修复改为 404（防误关探测），旧断言幂等 200 "closed" 过期
3. GET 未知路径被 plan31 SPA fallback 接管回 index.html（200）——改 POST 未知路径落服务端真 404
4. GET 心跳测试的结构性缺陷：helper 每次自建 SessionManager，测试外建 session 对 handler
   不可见——新增 `handle_request_with_sessions` 注入共享存储变体

**性质**: 已修复（测试过期断言对齐当前协议契约）

---

## 2. distributed 域：`grpc_e2e_tests.rs`（3 失败 → 已改判：机器环境，非代码）

**文件**: `tests/grpc_e2e_tests.rs`  
**失败测试**:
- `grpc_append_entries_reaches_follower`
- `grpc_request_vote_reaches_follower`
- `grpc_full_cluster_replication_cycle`

**根因（2026-08-25 深夜实锤，改判）**: **Windows 防火墙 Public 配置文件按二进制拦截入站连接，
连 127.0.0.1 环回都被丢弃 SYN（表现 os error 10060 超时，而非 refused）**。
以太网被分类为 Public（Internet）→ Public 配置文件防火墙启用 + 默认入站阻断；
测试 exe / python.exe 无放行规则 → 环回入站被静默丢弃。与代码无关（CI 上 8/13 曾全绿）。

**证据链**:
1. 裸 Python TCP 自连超时（沙箱/非沙箱均超时，排除沙箱伪影）
2. `127.0.0.1:135`（svchost 有放行规则）0.00s 秒连 vs `:445`/python 监听口（无规则）超时
3. 给 python.exe 加临时入站放行规则 → 自连 0.00s 通 → 删规则复现超时（因果钉死）
4. 给测试 exe 加临时放行规则 → **4/4 全绿（3.54s，原 3 失败为 13.5s 超时态）** → 规则已删

**保留的防御修复**: `crates/pks-distributed/src/grpc_transport.rs:141` reqwest builder 加
`.no_proxy()`——节点间 Raft 直连 peer，本机代理软件（Clash 系，ProxyServer=127.0.0.1:7897
曾配置）开启时会劫持环回流量且不支持 h2 prior-knowledge。当前 ProxyEnable=0 无影响，
属防御性修复。`cargo check -p pks-distributed --features distributed` 绿。

**本机复跑办法（2026-08-26 已解，保留备查）**: 曾需临时防火墙规则；现已把以太网
NetworkCategory 从 Public 改为 Private（Set-NetConnectionProfile）——Private 配置文件
防火墙本机为关，环回入站永久放行，grpc_e2e 4/4 直接绿。若日后网络环境变动复现
环回超时（os error 10060 而非 refused），先查 `Get-NetConnectionProfile` 的
NetworkCategory 是否回到 Public。

**性质**: 机器环境（防火墙策略），非 pre-existing 代码缺陷

---

## 3. executor 域：S23.0 fail-closed auth（32 文件，~200+ 失败）

**根因**: Plan23 S23.1 注入 RBAC 授权器（fail-closed 默认，仅超管理员放行），
大量旧测试直接用 `PksDb::open_memory()` 或 `db.execute()` 无 auth 上下文，
触发 `anonymous lacks permission`。

**影响面（32 文件）**:
```
tests/executor_admin_transaction_tests.rs          (4 fail - 已修复)
tests/executor_crud_functionality_tests.rs         (16 fail)
tests/executor_crud_simple_tests.rs               (已验证绿 20260827)
tests/executor_crud_tests.rs                      (已验证绿 20260827)
tests/executor_dispatch_post_tests.rs             (19 fail)
tests/executor_comprehensive_execution_tests.rs   (已验证绿 20260827)
tests/executor_coverage_supplement_tests.rs       (已验证绿 20260827)
tests/executor_boundary_exception_tests.rs        (已验证绿 20260827)
tests/executor_ops_boundary_tests.rs              (已修复 - 有 with_authorizer)
tests/executor_saga_ops_tests.rs                  (已修复 - 有 with_authorizer)
tests/executor_dedup_graph_altindex_boundary_tests.rs (已修复)
tests/executor_select_tests.rs                    (已验证绿 20260827)
tests/executor_insert_tests.rs                    (已验证绿 20260827)
tests/executor_delete_tests.rs                    (已验证绿 20260827)
tests/executor_update_tests.rs                    (已验证绿 20260827)
tests/executor_aggregate_tests.rs                 (已验证绿 20260827)
tests/executor_auto_embed_tests.rs                (已验证绿 20260827)
tests/executor_call_tests.rs                      (已验证绿 20260827)
tests/executor_camal_ops_tests.rs                 (已验证绿 20260827)
tests/executor_dedup_ops_tests.rs                 (已验证绿 20260827)
tests/executor_graph_altindex_camal_ops_tests.rs  (已验证绿 20260827)
tests/executor_graph_rag_tests.rs                 (已验证绿 20260827)
tests/executor_kg_ops_tests.rs                    (已验证绿 20260827)
tests/executor_kg_reasoning_wrapper_tests.rs      (已验证绿 20260827)
tests/executor_diskann_ops_tests.rs               (已验证绿 20260827)
tests/executor_dispatch_coverage_supplement_tests.rs (已验证绿 20260827)
tests/executor_dispatch_tests.rs                  (已验证绿 20260827)
tests/executor_dispatch_validate_tests.rs         (已验证绿 20260827)
tests/executor_drop_table_tests.rs                (已验证绿 20260827)
tests/executor_pipeline_boundary_tests.rs         (已验证绿 20260827)
tests/executor_pipeline_hardening_tests.rs        (已验证绿 20260827)
tests/executor_text_hybrid_ops_tests.rs           (已验证绿 20260827)
tests/executor_transaction_tests.rs               (已验证绿 20260827)
tests/executor_transaction_ttl_tests.rs           (已验证绿 20260827)
tests/executor_vector_search_ops_tests.rs         (已验证绿 20260827)
tests/executor_compound_tests.rs                  (已验证绿 20260827)
tests/executor_compound_single_table_tests.rs     (已验证绿 20260827)
tests/executor_compound_helpers_tests.rs          (已验证绿 20260827)
tests/executor_columnar_ops_tests.rs              (1 fail - 已修复)
tests/executor_state_tests.rs                     (已验证绿 20260827)
tests/executor_utils_tests.rs                     (已验证绿 20260827)
tests/executor_submodules_boundary_tests.rs       (已验证绿 20260827)
```

**标准修复模式**（已修复 4 个文件）:
```rust
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::auth::Principal;

fn execute_as_admin(
    db: &PksDb,
    req: &DsqpRequest,
) -> pks_db::error::PksResult<pks_db::protocol::DsqpResponse> {
    scope_with_auth_sync(Some(Principal::super_admin("test")), None, || {
        db.execute(req)
    })
}
```

**性质**: pre-existing（S23.0 安全加固后的正常行为）

---

## 附 A：已修复项索引（2026-08-25 清账）

| 文件 | 修复内容 | 验证结果 |
|:---|:---|:---|
| `tests/executor_dedup_graph_altindex_boundary_tests.rs` | S23.0 auth 包装 | 4 文件 90 测试全绿 |
| `tests/executor_ops_boundary_tests.rs` | S23.0 auth 包装 | 已绿 |
| `tests/executor_saga_ops_tests.rs` | S23.0 auth 包装 | 已绿 |
| `tests/executor_columnar_ops_tests.rs` | `Int64`→`I64` serde 外层标签断言 | 9/9 全绿 |
| `tests/executor_admin_transaction_tests.rs` | S23.0 auth 包装 + 未知 txn commit 幂等语义 | 7/7 全绿 |
| `crates/pks-spatial/src/rtree/persist.rs` | i18n 断言双语兼容 | 49/49 全绿 |
| `tests/mcp_http_core_tests.rs` | 清理 debug eprintln | 已清理 |
| `crates/pks-engine/src/plugin/tests/embedding_plugin_response_parse_tests.rs` | i18n 断言双语兼容 ×3 | 40/40 全绿 |
| `crates/pks-engine/src/plugin/tests/embedding_plugin_tests.rs` | i18n 断言双语兼容 ×1 | （同上） |
| `crates/pks-engine/src/engine_config.rs` | **真生产 bug**：open_with_config 硬编码 pax 缺 pax→bitcask 回退（与 builder.rs:439 对齐） | plugin_integration 11/11 全绿 |
| `crates/pks-engine/src/plugin/tests/plugin_integration_tests.rs` | list_tables 系统表 `__` 过滤 | （同上） |
| `tests/engine_plugin_boundary_tests.rs` | ①bitcask 禁用回退语义改写 ②系统表过滤 ×2 ③重复建表改断言 bitcask backend_impl.rs:33 防覆盖硬化（"already exists"） | 29/29 全绿 |
| `tests/config_submodules_boundary_tests.rs` | save_binary 改断言 🟠-6 `pks_atomic_write` 自动建父目录语义 + 往返校验 | 52/52 全绿 |
| `tests/round28_wal_boundary_tests.rs` | ①超长表名改断言 STORAGE-003 u16::MAX 边界（拒绝截断写入） ②invalid_path 改"文件占位当目录"构造法（Windows 盘根路径可创建，原路径非真无效） | 25/25 全绿 |

### 附 A 续（2026-08-25 深夜：executor 批量收口 + saga 域攻坚）

**真生产 bug 修复（本轮新增 5 个 + 1 个此前已修）**:

| # | 位置 | bug 与修复 | 回归证据 |
|:--|:---|:---|:---|
| 1 | `crates/pks-executor/src/pipeline/saga_ops.rs:233` | 补偿失败静默：audit-25 🔴-3 修复曾把补偿失败升级为 `Err(Internal)`，但 `?` 提前返回丢弃补偿明细且 saga journal 永不关闭（僵尸）→ 回归正确语义：补偿 best-effort，失败记录进 step_results + `tracing::error!`，正常走完 mark_saga_complete | saga 全域 6 文件 119 测试全绿 |
| 2 | `crates/pks-executor/src/pipeline/saga_ops.rs:140` | 步骤解析失败（unknown operation）走 `Err` 提前返回 → journal 僵尸（后续 saga 全被 `ensure_no_incomplete_saga` 拒绝）→ 统一失败路径：记录 step_result + 补偿 + failure_with_compensation + mark_complete + Ok(错误响应) | journal hex-decode 实证 saga_2 僵尸挂起 |
| 3 | `crates/pks-storage/src/saga/executor.rs:27` | 并发 torn frame：🔴-18.123 回归修复删 JOURNAL_FILE_CACHE 时连带删掉了其互斥串行化 → 并发 append 交错写坏帧 → 加进程级 per-path `Arc<Mutex<()>>` 写锁（不恢复缓存本体） | torn 帧探针复现 + 修复后不复现 |
| 4 | `crates/pks-storage/src/saga/executor.rs:172,196` | 撕裂尾块静默截断：`read_exact` 无法区分干净 EOF 与 1-3 字节撕裂长度前缀（都抛 UnexpectedEof）→ 字节级探测：Err(0)=干净 EOF 继续，Err(1-3)=StorageError 要求人工检查；记录中部撕裂同样报错 | 55 字节 2 完整帧 + 0 残留仍误报的探针实证 |
| 5 | `crates/pks-bitcask/src/bitcask_backend/get.rs:35` | 显式主键插入路径：`ensure_pk_unique` 的 get() 先于 `insert_many_with_txn` 的 ensure_namespace 跑 → namespace 不存在时误报重复主键 → NamespaceNotFound 语义 = Ok(None)（表从未写入，无行可取） | executor 后段插入测试全绿 |
| 6 | `crates/pks-storage/src/pax_backend/utils/filter.rs:381`（此前已修） | 原子算子 Plan34 拆分丢失：`apply_atomic_op` 返回值/两形态（算子对象 vs 字面值）语义在拆分时被抹平 → 恢复 `PksResult` 返回 + WAL 重放 Update 条目算子对象分支（backend_helpers.rs:73、pax_table.rs:232） | pax 域测试绿 |

**测试校准（非 bug，过期断言对齐当前契约）**:

| 文件 | 内容 |
|:---|:---|
| `tests/executor_auto_embed_tests.rs` | 6 处维度断言校准：b917e4b4 (7/6) 契约改为上报实际 `manager.dimension()`，dummy 钳位 ≥256，remote 不再是合法 provider——测试落后契约 7 周 |
| `tests/executor_admin_transaction_invariant_tests.rs` | commit 后再 commit / rollback 后再 rollback 校准为 `is_ok()` 幂等语义（storage commit() 已把 txn 移出 map，未知 txn_id = no-op 成功，防僵尸事务悬挂） |
| `tests/executor_pipeline_hardening_tests.rs` 等 4 文件 | msgid i18n 校准（"unknown operation"/"steps must not be empty" 英文源串断言，不走中文翻译）；unknown-op saga 改断言 Ok(error response) |
| `tests/pipeline_state_machine_tests.rs` | BUG-18-001：空 pipeline steps 一律拒绝（on_error 存在不再豁免） |

**S23.0 auth 批量包装（本轮 session 累计 24 个测试文件全绿）**:
`executor_compound_single_table` / `executor_kg_ops` / `executor_drop_table` /
`executor_admin_transaction_invariant` 等，统一 `scope_with_auth_sync(Some(Principal::super_admin(...)), None, || db.execute(...))` 包装。
另：`crates/pks-executor/src/state.rs:641` saga journal 目录追加 `inst_{instance_id}` 子目录——
`EXECUTOR_INSTANCE_ID` 是进程级全局（state.rs:39），线程命名测试目录曾互相碰撞。

**benches 看门狗修复（2026-08-25 深夜）**:
`benches/nightly_loop.bat` 两处（主循环 `:round_done` + recluster `:rc_round_done`）归档前校验
本轮日志含完成标记（`═══ TPC-H 基准完成`），无标记 = 崩溃/被杀 → 只归档日志为 `_partial`，不搬运旧报告冒充本轮结果。
新助手 `benches/check_round_complete.ps1`（UTF-8 BOM + 码点拼接中文标记，规避 PS 5.1 ANSI 误读与 findstr CP936 匹配失败）。
实证：run2 完整日志→complete/RC=0，run3 残缺日志→partial/RC=1。

---

**结论**: 已修复 14 文件全部验证通过（含 1 个真生产 bug：engine_config.rs pax 回退缺失）；
深夜补录再收口 24 个 executor 测试文件 + saga 域 6 文件 119 测试，新增真生产 bug 5 个
（saga×4：补偿静默/解析失败僵尸 journal/并发 torn frame/撕裂尾静默截断；bitcask get-ns 误报）。
2026-08-26 终局：mcp 7 失败修复（25/25 绿，协议演进过期断言）；grpc_e2e 防火墙环境解
（网卡改 Private，4/4 绿）。**台账全部清零，无遗留 pre-existing 项。**

### 补录（2026-08-26 白天，校验体系补课批次中发现）

| 项 | 状态 | 说明 |
|:---|:---|:---|
| `crates/pks-storage/tests/table_handles_tests.rs` | pre-existing | S6 测试归位误迁：`use crate::PksDb` 在 pks-storage 无此类型（应属 pks-engine），编译断。归位待同事 |
| `crates/pks-storage/tests/zset_view_invariant_tests.rs` | ✅ 已修 | 同类迁移残渣：`ChangeOp` 根导出缺失 → 改 `pks_storage::observe::ChangeOp` |
| `column_chunk_secure_tests` | pre-existing | feature 配置校准：无 crypto-gm 时 3 个 provider 依赖测试失败；有 crypto-gm 时 `no_provider_returns_error` 前提被 feature 默认 provider 破坏。seal 层与块帧无关 |


---

## 补录（2026-08-27 夜：executor 域 35 项"待验证"全清）

全量实跑结论：**30 项此前已绿**（S23.0 auth 包装等修复在早前批次已覆盖），
**5 项真修**（全部是断言滞后于行为演进，非生产 bug）：

| 文件 | 根因 | 修法 |
|:---|:---|:---|
| executor_crud_simple_tests | 空 filters Delete：一刀切保护已改 v1.6 意图治理（MetaWhyRequired） | 断言改锁 v1.6 首发半边 |
| executor_coverage_supplement_tests | graph.rs 反向边注入（DSQP §3.3 双向 JOIN，同事 WIP）后 A→C 变 1 跳 | 期望 2 跳→1 跳（双向语义） |
| executor_graph_altindex_camal_ops_tests | graph_query_degree 缺索引：ENGINE_ERROR 已改 §3.3 零报错（degree 0 + exists=false，同事 WIP） | 断言对齐零报错策略 |
| executor_text_hybrid_ops_tests | HybridSearch 缺 vector：已改三层降级（auto_embed→BM25 fallback），不再 ValidationError | 断言锁 search_mode 降级标注 |
| executor_submodules_boundary_tests | dry_run×危险操作：v1.6 下意图闸门（L1+L2）先于 dry_run——首发必 pending_confirmation，确认重放后才短路 | 重写为三段式顺序锚（缺 why 拒 / 带 why pending / 带 token 后 dry_run 短路） |

注：graph.rs 反向边与零报错策略是同事未落库 WIP 的行为，本批测试按**目标语义**
对齐（其落库后无需再改）。executor 域 S23.0 fail-closed 项至此全部关闭。
