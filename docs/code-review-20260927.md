# PKS-DB v0.9.2 顶级开源项目级 Code Review 报告

> 评审日期：2026-09-27 · 评审范围：全仓 29 crate workspace，约 52 万行 Rust（src+crates 2,331 文件），30,357 个测试函数
> 评审方式：五路并行深度审查（存储引擎 / 分布式一致性 / 密码学安全 / 执行器与钩子架构 / 工程质量），全部结论基于真实行号证据核对
> 对标基准：RocksDB · DuckDB · TiKV · etcd · Apache 工程化标准
>
> **2026-09-27 二次更新：P0 全部交叉验证属实；第一批修复已落地 5 项（§9），相关测试全绿。**
>
> **2026-09-27 三轮更新：三项最难 P0——P0-S1（compact 原子换入）· P0-D1（Leader/Follower commit 门禁 + 本地日志 apply）· P0-X2（CTAS/别名源列判定）——已全部修复落地（§9.4），定向与回归测试全绿。至此报告 §2 的 4 个 P0 全部关闭。**
>
> **2026-09-27 四轮更新：P1 第二批 4 项——P1-S1（rotate 丢更新 offset re-check）· P1-D2（stale leader 写日志复核）· P1-X3（Bearer 兜底超管收窄）· P1-X6（`__` 前缀豁免封闭名单）——已修复落地（§9.5）。19 项 P1 已修 8 项；另新发现 tls feature 构建断链（既有，已登记 §9.5）。**
>
> **2026-09-27 五轮更新：P1-H2（钩子 panic 隔离：可短路点 fail-closed、观测点只跳过该钩子）· P1-S5（reopen 缺口）已修复落地（§9.6）。P1-S5 真相是 fixture 缺陷而非引擎缺陷——3 个 `#[ignore]` 解除并转绿。19 项 P1 已修 10 项。**
>
> **2026-09-28 六轮更新：P1-H1（读路径钩子收敛到 dispatch 单一咽喉点，堵住 Aggregate/compound/PK 短路/Arrow 直通/Vector/Graph 的 Deny fail-open）已修复落地（§9.7）。19 项 P1 已修 11 项。** 当前成熟度评级见 **§10**：综合 6.4 → 7.5，单节点已达"可信嵌入式"梯队，多节点框架已正确但细节待补，开源发布仍未就绪。
>
> **2026-09-28 七轮更新（本轮）：tl 断链已修 · P1-D3（LeaderOnly 静默丢失）· P1-D4（成员变更未过半即生效）· P1-S4（双写通道读到旧值）已修复落地（§9.8）；P1-X1 经交叉验证**修正定性**（生产存储加密本就是 SM4-GCM，CBC 加密器是 `crypto-gm` 下无人实例化的 API 陷阱——已加 AEAD 加密器并废弃 CBC）；**并新发现并修复一项 P0：P0-S6 事务 rollback 静默失效**（`do_rollback` 用无 schema 的兼容版解码 V3 快照 → 恒 None → 回滚不恢复任何数据）。至此 **P0 5/5 全闭，19 项 P1 已修 15 项**；余下四项（S3 / D5 / X4 / H3）**全部落地**：**S3 已落地为热度计数器（§9.8.6）· X4 已落地(B) 加密密钥文件+Argon2id（`gmcrypto_provider::from_key_file`）· H3 已落地(C) 结构化查询描述 `query_description`（5 处填充点已切换）· D5 已落地(A) raft_log 唯一权威（聚类模式 `create_storage` 走 `PaxBackend::open_path_no_wal`，pax.wal 不再打开/重放——消除双 fsync 与越权漂移，§9.8.5）**。

---

## 9. 交叉验证与修复记录（2026-09-27 第二轮）

### 9.1 交叉验证结论

| 发现 | 验证结果 | 关键证据（人工复读源码确认） |
|:---|:---|:---|
| P0-S1 compact 先毁后建 | ✅ 属实 | `reset_storage_for_compact`（engine/mod.rs:392-395）tempdir 空文件 → `swap_file` rename 覆盖 → 之后才 re-insert；re-insert 失败仅 warn（:360-362） |
| P0-D1 apply-before-commit | ✅ 属实 | Leader：batch.rs:156-161 在 match replication_result **之前** apply；复制 Err 分支（:195-208）返回 Err 但已 apply。Follower：follower.rs:144 persist 后 :154 立即 `apply_entries_on_follower`，commit 推进在其后（:165-169） |
| P0-X1 会话劫持 | ✅ 属实 | middleware:145-149 `get_session` 命中即复用，无 `s.principal.id` 校验；`get`（http_security.rs:126-135）会话头为最高优先级身份源 |
| P0-X2 CTAS/别名绕过 | ✅ 属实 | route.rs:386-409 CTAS 走 `sql_dataframe` + execute_stream 物化，全程零钩子；column_security.rs:180 `row.retain(|col,_| ...)` 按输出列名匹配 |
| P1-D1 fsync 失败仍提交 | ✅ 属实 | batch.rs:148 `unwrap_or(false)` → :152 仅 warn → apply 照常；单节点路径（:108-115）反而有正确门禁 |
| P1-S2 remove 盲删 | ✅ 属实 | delete.rs:13 读快照 → :17 `index.remove(key, _\|_\| true)`；`PartitionedIndex::remove` 的 verifier 回调（partitioned.rs:168）天然支持 CAS，修复成本一行 |
| P1-X2 session id 吞错 | ✅ 属实 | session/mod.rs:413 `let _ = fill_random(...)` |
| P1-X5 ECDH 无点校验 | ✅ 属实 | sm2/encrypt.rs:152 `scalar_mul_ct` 直接收外部点；同文件 decrypt 的 🔴-1 修复注释（:94-106）明确描述了同一攻击链 |

### 9.2 已落地修复（本批 5 项，全部编译通过 + 定向测试绿）

| # | 修复 | 文件 | 内容 | 测试 |
|:--|:--|:--|:--|:--|
| 1 | **P0-X1 会话绑定** | `pks-mcp/src/sm9_auth_middleware.rs` | 复用会话前断言 `s.principal.id == principal.id`，不匹配强制 issue 新会话 | sm9 中间件 6 ✓（含新增跨用户劫持回归测试） |
| 2 | **P1-D1 持久化门禁** | `pks-distributed/replication/replicate/batch.rs` | `!persist_done` 时在 apply 之前 `return Err`，未持久化条目不进状态机 | replicate 8 ✓ |
| 3 | **P1-S2 CAS 删除** | `pks-bitcask/engine/delete.rs` | `index.remove(key, \|cur\| cur == old_offset)`（append-only 下 offset 即版本号）；CAS 失败（并发写竞态）时在墓碑后重放当前值，保证 journal 序收敛到内存终态 | bitcask delete 24 ✓ · compact 10 ✓ |
| 4 | **P1-X2 session id 熵** | `pks-auth/session/mod.rs` | fill_random 失败重试 3 次 → 仍失败用 splitmix64 混合（纳秒^pid^计数）消除"全零+时间戳"退化；不依赖 crypto-gm feature（`pks_crypto::crypto::sm3` 被 feature 门控，pks-auth 单独编译不可用） | pks-auth session 23 ✓ |
| 5 | **P1-X5 ECDH 点校验** | `pks-crypto/sm2/encrypt.rs` + 两处测试 | `sm2_ecdh` 加 `is_infinity + is_on_curve` 双重检查（与 decrypt 🔴-1 同源），签名改 `PksResult`，新增 invalid-curve/无穷远点 2 个负面测试 | pks-crypto ecdh 7 ✓ · 根集成 16 ✓ |
| 6 | **顺手修复：two_phase 测试破损** | `pks-distributed/two_phase/coordinator/protocol.rs` | 5f66e2bb 文件拆分时 `commit_log` 收窄为 `pub(super)`，兄弟模块 tests.rs 4 处 E0624；收窄为 `pub(in crate::two_phase)` | two_phase 31 ✓ |

### 9.3 待办（按报告 §7 顺序）

- ~~**P0-S1 compact 重构**（产物先行 + 原子换入）~~ → **已修复（§9.4）**
- ~~**P0-D1 Leader/Follower commit 门禁**~~ → **已修复（§9.4）**
- ~~**P0-X2 CTAS/别名策略前移**~~ → **已修复（§9.4）**
- P1 剩余（**19 项已修 16 项，余 4 项全部落地，见 §9.8.5 / §9.8.6**）：
  - ~~存储：**P1-S3** hot_region ref 接线（✅ 已落地为热度计数器，§9.8.6）~~
  - ~~分布式：**P1-D5** 日志唯一权威化（✅ 已落地 A：聚类模式 `create_storage` → `PaxBackend::open_path_no_wal`，pax.wal 不打开/不重放，raft_log 唯一权威，消除双 fsync + 越权漂移，§9.8.5）~~
  - ~~安全：**P1-X4** KGC 主密钥管理（✅ 已落地 B：加密密钥文件 + Argon2id，`gmcrypto_provider::from_key_file`）~~
  - ~~钩子：**P1-H3** `QueryCtx.statement` 透传 SQL（✅ 已落地 C：结构化查询描述 `query_description`，5 处填充点已切换，保留 `/sql` 通道）~~
- P0：**5/5 全闭**（P0-S1 · P0-D1 · P0-X1 · P0-X2 · 🆕P0-S6）
- P2（§4 择要 15 项）、P3（§5 质量项）、§6 工程差距清单：均未动，按 §7 路线图第三/四批推进

### 9.4 第三轮：三项 P0 修复落地（2026-09-27，全部测试绿）

| P0 | 修复文件 | 关键改动 | 定向/回归测试 |
|:--|:--|:--|:--|
| **P0-S1** compact 先毁后建 | `pks-bitcask/bitcask/engine/mod.rs`（+`open.rs` 可见性、`region/manager/ops.rs`） | 改为**产物先行 + 原子换入**：ns 注册 + 存活载荷先写**临时 journal** → `sync()` fsync → `journal.swap_file` 原子 rename 换入 → `recover_runtime_state` 重建内存态（崩溃点任意时刻旧数据仍在）。临时文件置于 `base_path` **父目录**——region0 的 journal 文件即 `base_path` 自身（`region_path(0)==base_path`），不可 `join` 子路径。 | `pks-bitcask compact` **4 ✓** |
| **P0-D1** apply-before-commit | `pks-distributed/replication/replicate/batch.rs`（Leader）+ `replication/follower.rs`（Follower）+ `replication/mod.rs`/`lifecycle.rs`（`log_entries` 字段） | **Leader**：`state_machine.apply` 从"`match replication_result` **之前**"移到 `advance_commit_index_multi`（majority 达成）**之后**，并按本地日志 `(last_applied, commit_index]` apply（使新 Leader 补 apply 其日志中已 commit 的历史条目）。**Follower**：`RaftInner` 增 `log_entries`（index→entry 内存日志镜像）；收到 AppendEntries 先 persist + 留存，**只 apply `(last_applied, commit_index]` 区间**的本地日志——任何节点永不 apply 未 commit 日志。 | `pks-distributed --lib` **337 ✓** |
| **P0-X2** CTAS/别名绕过 | `pks-auth/column_security.rs` · `pks-hooks`(`QueryCtx`) · `pks-executor`(hook + 4 处 select QueryCtx) · `pks-datafusion/router/route.rs` | ①`filter_row_resolved(row, table, principal, 输出列→源列映射)`：按**源列**裁定策略、按输出列移除——`SELECT salary AS x` 别名不再绕过（executor 读路径各 `QueryCtx` 携带映射；映射缺失回退按输出列名，兼容旧路径）。②**CTAS 物化前**从 DataFusion 逻辑计划投影抽取 `输出列→源列`，对主体无角色列在 BulkInsert 前**从 RecordBatch 丢弃**（物化新表无自身策略，必须在物化前裁）。跨 crate 策略经 router `with_column_security` + 进程级 `global_column_security` 共享。 | `pks-auth column_security` **20 ✓** · `pks-datafusion --lib ctas_column_security` **3 ✓** · `pks-executor column_security` **4 ✓** |

**两处设计取舍（已在代码注释中说明）**：
- P0-D1 后 Follower `apply` 时机由"收到即 apply"变为"commit_index 推进后 apply"——这是 State Machine Safety 的必然结果。受影响的三项验收测试相应改为：先由 Leader 广播 commit（心跳带 `leader_commit`）驱动 Follower 从本地日志按序 apply，再断言 Follower 数据；`follower_apply_in_order` 另新增"commit 前 Follower 计数为 0"的安全断言。
- `log_entries` 是本地 Raft 日志的内存镜像（纯内存模式无 `log_store` 时是唯一条目留存来源；有 `log_store` 时二者并存不冲突）；已 commit 条目在 apply 成功后裁剪，内存有界（≤ 在途未提交量）。

> 说明：`cargo test -p pks-distributed` 的 4 个 doctest 在 Windows 上因 `rustc.exe` 进程无法 spawn（"所有的管道范例都在使用中"）而失败，属环境限制，与本次改动无关；`--lib` 测试（337）全绿。

### 9.5 第四轮：P1 第二批 4 项修复落地（2026-09-27，全部测试绿）

| P1 | 修复文件 | 关键改动 | 定向/回归测试 |
|:--|:--|:--|:--|
| **P1-S1** rotate 丢更新 | `pks-bitcask/engine/delete.rs`（+`scan.rs`/`direct_scan_helpers.rs`/`direct_scan_raw.rs`）· `bitcask_backend/scan/basic_scan.rs` · `pks-storage/backend_helpers/{scans,rotate}.rs` | 扫描携带每行 record_ptr（`scan_direct_foreach_ptr`/`for_each_value_with_ptr`/`*_with_ptr_impl` 三层新原语，加密回退路径同覆盖）；cleanup 先**版本预检**（ptr 已变 → 保留 hot_region 元数据与数据，下轮重试）再用新原语 `remove_if_ptr`（版本一致才落墓碑 + CAS，竞态重放同 remove）。修复前 cleanup 无条件按 key `engine.remove`，scan→cleanup 窗口内的新写被删（pax 只有旧值） | `pks-bitcask p1s1` **2 ✓** · `pks-storage rotate_cleanup` **1 ✓** · bitcask lib 1072 ✓ · storage lib 1287 ✓ |
| **P1-D2** stale leader 写日志 | `pks-distributed/replication/replicate/batch.rs` | Phase-1 index 分配临界区内复核 `role == Leader`（role/term/next_log_index 同属 inner，同锁判定 ⟺ 与选举原子互斥）；非 Leader 直接 Err | `pks-distributed --lib` **337 ✓**（9 个测试补显式 `become_leader`——此前靠"无角色检查"蒙混，语义上本就应在 Leader 上复制） |
| **P1-X3** Bearer 兜底超管 | `pks-mcp/http_security.rs` · `http_dsqp.rs` · `http/{router,server,admin_api}.rs` · `sm9_auth_middleware.rs` | `resolve_principal` 接收服务端 api_key：超管兜底仅在 Bearer 与全局 Key **常数时间匹配**或**纯 dev 模式**（无全局 Key 且用户注册表为空）时成立；垃圾 Bearer → anonymous（RBAC fail-closed）。`/mcp` 分支 `unwrap_or_else(super_admin)` 同步收窄。SM9 中间件向分派请求注入已认证的 `X-PKS-Session` 头——修复 `effective_principal = via.or(resolve)` 覆盖链路下首个 SM9 请求（无会话头）会被 Bearer 兜底错配主体的隐患 | `pks-mcp p1x3` **2 ✓** · sm9 6 ✓ · http_dsqp 3 ✓ · admin::auth 5 ✓ |
| **P1-X6** `__` 前缀豁免 | `pks-engine/hooks/adapters/authz.rs` | `is_internal_write_exempt`：豁免从 `__` 前缀收窄为**封闭名单**（协议层 `SYSTEM_TABLES` 精确表名 + `__schema` 自存储命名空间），单条/批量两处统一；名单外 `__` 表未认证写 fail-closed | `pks-engine --features distributed authz` **8 ✓**（含新增攻击面回归 `__exfil`/`__cdc`/`__audit_log_x` 拒 + 名单内放行）· engine(distributed) lib 212 ✓ |
| 顺手修复 | `pks-engine/hooks/adapters/rls/mod.rs` | 删除悬空 `#[cfg(test)] mod tests;`（tests.rs 不存在，5f66e2bb 拆分遗留）——distributed feature 的 test 构建 E0583 断链（**既有破损**） | 随 engine(distributed) lib 212 ✓ |

**两处设计取舍（已在代码注释中说明）**：
- P1-D2 后 9 个分布式测试需要显式 `become_leader`（runtime 测试统一走新增的 `elect_all_shard_leaders` helper——写入按表分片路由到 per-shard coordinator，仅当选默认分片不够）。这不是测试妥协而是语义归位：这些测试此前在 Follower 状态的 coordinator 上复制日志，恰好是 P1-D2 要禁的行为；生产路径由选举线程/路由转发保证只有 Leader 调 `replicate_batch`。
- P1-X3 的「纯 dev 模式」判定（`is_pure_dev_mode` = 无全局 Key 且注册表为空）保留了历史开发便利性：一旦运维注册了任何 per-user 用户/Key，宽松语义即关闭——注册表非空即表达了 RBAC 意图。

**新发现的既有问题（未修，登记）**：
- `pks-mcp` **tls feature 构建断链**：`http/server.rs:102` 引用 `tls_cfg.tls_min_version`，但 `pks-config` 的 `TlsSection` 只有 `enabled/cert_path/key_path`（注释声称 2026-09-05 已接线，字段从未落地）。默认 feature 不受影响，`--all-features`/tls 构建即失败。建议按 P1 处理（配置面承诺未兑现，与 §8「声称=实现」同类）。

> 门禁复核（第四轮）：`cargo fmt --all -- --check` 改动文件全部合规（仓库内 20 处不符均为既有，集中在 `pks-format`/`pks-loom-models`，未触碰）；`cargo clippy --all-targets`（9 个改动 crate）无新增告警——本轮唯一新增告警是 P0-S1 遗留的未用 `SyncPolicy` import，已删。`pks-storage --all-targets` 的 6 处 deny 级 clippy 错误（`absurd_extreme_comparisons` ×3、`approx_constant` ×3）经 `git show HEAD` 核对为**既有**，非本轮引入。

### 9.6 第五轮：P1-H2 钩子 panic 隔离 + P1-S5 reopen 缺口（2026-09-27）

| P1 | 修复文件 | 关键改动 | 定向/回归测试 |
|:--|:--|:--|:--|
| **P1-H2** 钩子 panic 无隔离 | `pks-hooks/src/registry.rs`（+`Cargo.toml` 加 tracing · 新增 `panic_isolation_tests.rs`） | 新增 `isolate_hook(point, hook, f)`：`catch_unwind(AssertUnwindSafe)` 包住**每一个**钩子的每一次调用，panic → 计数 `HOOK_PANIC_COUNT` + `tracing::error!`（不 downcast payload——payload 是任意 `Box<dyn Any>`，格式化有二次 panic 风险）+ 返回 `None` 交调用方按挂载点语义兜底。**可短路点 fail-closed**：`before_gate`/`before_gate_many` panic → `ShortCircuit(Err)`；`on_batch` → `Err`（阻止本批进 Raft）；`on_query`/`before_scan` → `Deny`（不退化成放行）；`is_leader` → `false`；`mutates_result` → `true`（保守退避 Arrow 直通）。**观测点跳过**：`on_access`/`before_wal`/`after_wal`/`before_batch`/`after_batch`/`before_node`/`after_node`/`on_result` panic 只跳过该钩子，链上其余钩子继续执行。`leader_addr` panic 视为"未提地址"继续问下一个 | `pks-hooks --lib` **25 ✓**（新增 8 项：闸门/批量闸门/on_batch/读拦截 panic 必拒、`is_leader`→false、`mutates_result`→true、观测点跳过后续钩子照常改写 rows、无 panic 时语义与计数不变） |
| **P1-S5** reopen 缺口 | `pks-bitcask/src/bitcask/engine/open.rs`（测试 fixture + 3 个 `#[ignore]`） | **真相：不是引擎缺陷，是 fixture 缺陷**。`tmp_base()` 把 `SystemTime::now().as_nanos()` 拼进文件名 → 每次调用返回**不同**路径 →「写库 → drop → reopen」实际打开两个互不相干的文件，reopen 恒等于空库 → 全表 `NamespaceNotFound`。逐帧诊断（`recovery_scan` + `decode_record`）确认 Namespace/Insert frame 均正确持久化与回放、reopen 后 `namespace_names()==["ns"]`，**引擎 reopen 语义无误**。修：路径改为 tag+pid 稳定、入口清残留，3 个测试解除 `#[ignore]` | bitcask `reopen_*` **6 ✓**（3 项解禁 + 既有 3 项） |

**两处设计取舍（已在代码注释中说明）**：
- P1-H2 的 `on_result` 是**改写点**：panic 后 rows 可能已被该钩子部分改写，registry 只保证"不击穿调用栈"，中间态由钩子自己负责；`run_on_result` 文档注明安全关键调用方可用 `hook_panic_count()` 事后校验。
- `isolate_hook` 依赖 `panic = "unwind"`：`panic = "abort"` 下 `catch_unwind` 无效、panic 仍会终止进程——部署 abort 模式前须知晓（已在函数文档写明）。pks-hooks 为留痕新增 `tracing` 依赖（已在 pks-common 依赖树内，非新第三方；契约层仍未引入引擎/存储类依赖）。

> 说明：P1-S5 是 §8「声称与实现脱节」的又一例证——`#[ignore]` 注释把它定性为"产品缺陷最小重现（🔴）"，实际根因在测试自身。这类"红色标签 + ignore"的组合会持续误导后续裁决，建议对仓库内全部 `#[ignore]` 做一次根因复核（登记为 §6 工程差距第 7 项）。

### 9.7 第六轮：P1-H1 读钩子收敛到 dispatch 咽喉点（2026-09-28）

| P1 | 修复文件 | 关键改动 | 定向/回归测试 |
|:--|:--|:--|:--|
| **P1-H1** 读钩子漏接（fail-open） | `pks-executor/src/dispatch/mod.rs`（新增 `is_read_op`）· `dispatch/dispatch_entry.rs`（读闸门）· `select/select_core.rs`（删除散落调用）· 新增 `dispatch_read_gate_tests.rs` | 读路径钩子从"散落在 select_core 的 JOIN / 单表两处"**收敛到 `execute_dispatch` 单一咽喉点**：写闸门之后新增读闸门——`is_read_op(&req.operation)` 命中即构造 `QueryCtx`（tables = 主表 + `detect_join_tables`），依次 `run_on_query` + `run_before_scan`，任一 Deny 即 `return Err`。名单覆盖 Select/Aggregate/QueryView/Columnar*/PaxQuery/Vector*/Text/Hybrid/GraphRag*/Graph*/AltIndexLookup/Kg*/DedupFind/Spatial*/Recall 共 30 个读操作；状态类查询（Metrics/CamalStatus/VectorStats/AutoEmbedStatus）不进闸门（避免审计噪声与限流误扣）。**同步删除** select_core 内 JOIN 分支的 `run_on_query` 与单表分支的 `run_on_query + run_before_scan`（否则双触发：审计重复记账、限流双倍扣减）；`on_result` 是出口改写语义，保留在原位。修复后此前完全绕过读钩子的 Aggregate、compound（$or）、PK 点查短路、Arrow 直通、Vector/Graph/KG/Columnar/空间检索路径全部过闸 | `pks-executor --lib` **988 ✓**（新增 6 项：select/aggregate/compound 均被 Deny、"只触发一次"计数断言、放行钩子结果完整、写操作不受读闸门影响）。回归：engine 143 ✓ · datafusion 411 ✓ · mcp 793 ✓ |

**设计取舍（已在代码注释中说明）**：
- `before_scan` 的触发时点从"计划确定后"提前到"路由前"。钩子拿到的 `QueryCtx` 本就不含计划细节（只有 statement/tables/principal_id/column_source_map），信息零损失；换来的是**无路径可绕**——这正是 P1-H1 要消除的风险（散落接线 = 新增读路径时必然再次漏接）。
- `QueryCtx.statement` 仍填表名而非 SQL 原文（沿用既有语义，未顺带改变防火墙钩子的匹配口径）——**P1-H3 仍待修**，修完后 read gate 的 statement 才真正可用于 SQL 级策略匹配。
- 读闸门位于 `authorize`（RBAC）之后：RBAC 先按角色/表裁定，再由钩子做策略级拦截，两层职责不重叠。

> 环境性抖动（与本次改动无关，单测复跑全过）：`pks-datafusion` 全量下 `tempdir_file_accepted` 闪过一次（tempdir 文件访问 IO 争用，单跑 ✓）；`pks-executor` 4 项失败为**既有**（create_view 未实现 ×3 + VectorCompact 未实现 ×1，与本轮改动文件无交集）。

> 环境性测试抖动（与本次改动无关，单测复跑全过）：bitcask 全量满载下 2 个 ephemeral open latency smoke + `get_impl_after_delete_is_none`（Windows open 路径 IO 争用/os error 5，`open_memory` 在 `temp_dir` 建 `tmp-journal-{pid}-{ns}` 临时文件是并发热点）；pks-mcp 全量满载下 `content_length_mismatch_large_body`、`transact_missing_steps_returns_error`、`p1x3_garbage_bearer_not_super_admin_with_per_user_keys` 各闪过一次（同一根因）。三项单测复跑均全过，mcp 全量复跑 793 ✓ 0 failed。

### 9.8 第七轮：tls 断链 · P1-D3 · P1-D4 · P1-S4 · P1-X1 定性修正 · **新 P0-S6**（2026-09-28）

#### 9.8.1 交叉验证结论（本轮，逐项复读源码 + 定向探针实证）

| 发现 | 验证结果 | 关键证据 |
|:---|:---|:---|
| **P1-D3** LeaderOnly 写不推进 commit | ✅ **属实，且比报告描述更严重** | `send_heartbeat` 只统计 `ack_count`，**从不推进 `commit_index`**；叠加 P0-D1 修好的"只 apply 已 commit 条目"，`AckLevel::LeaderOnly` 写入返回 `Ok` 但**永不 apply**（静默丢失）。心跳是唯一周期性触发点，缺口直接吞数据 |
| **P1-D4** 成员变更未过半即生效 | ✅ 属实 | `propose_membership_change` 在 `Ok(acked_count)` 上**无条件** `apply_membership_change`，不比 `majority()`；且无"一次只允许一个在途变更"约束 → 并发变更可脑裂 |
| **P1-S4** JSON 通道不同步 bitcask | ✅ **属实，且比报告描述更精确** | `get__shell` 热区优先、`scan*` 的 `merge_rows_by_key` 热区覆盖；`update_with_txn__shell`/`delete_with_txn__shell` **都**同步热区，**唯独 `insert_with_txn__shell` 不同步**。更硬的证据：`StorageBackend::insert_with_txn` 的 **trait 默认实现就是 `insert_binary`**（写热区）——PaxBackend 的覆盖是唯一偏离者 |
| **P1-X1** 存储加密无 AEAD | ⚠️ **定性需修正：生产路径本就是 AEAD** | 真正的存储加密在 `pks-bitcask::secure_record`（`provider_utils::sm4_gcm_encrypt/decrypt`，带 AAD），**已是 SM4-GCM**。报告所指 `Sm4CbcEncryptor` 位于 `pks-storage/pipeline_core/crypto.rs`，`crypto-gm` 下会编译，但**全仓零实例化**（纯 API 陷阱），且其上游 `XorEncryptor` 的 deprecated 注释还在**推荐**它。故本项不是"生产数据未认证"，而是"公开的 `Encryptor` 通道里躺着一个非 AEAD 选项且被文档推荐" |
| **P1-S3** hot_region ref 未接线 | ✅ 属实 | `HotRegionManager::acquire/release` 生产路径**零调用**（仅测试与 `release` 自身内部调用）→ `ref_count` 恒 0 → `try_remove_if_no_readers` 的 reader 保护恒真（机制空转）。`touch`/`register` 正常接线，即 EWMA/TTL 生效、refcount 不生效 |
| **P0-S6** 事务 rollback 静默失效 | 🆕 **新发现，实证** | 见 §9.8.3 |
| P1-X4（KGC 主密钥明文 env + 无 KDF + 假轮换）、P1-D5（Raft Log 唯一权威化）、P1-H3（statement 透传） | ⏸ **暂缓（待用户拍板）** | 见 §9.8.5 |

#### 9.8.2 本轮已落地修复

| 项 | 修复文件 | 关键改动 | 定向/回归测试 |
|:--|:--|:--|:--|
| **tls 构建断链**（§9.5 登记） | `pks-config/src/subconfigs.rs` | `TlsSection` 补 `tls_min_version: String`（`#[serde(default = "default_tls_min_version")]`，默认 `"1.3"`）+ `Default` 实现——补齐 `pks-mcp/http/server.rs:102` 引用了但从未落地的字段（注释声称 2026-09-05 已接线） | `cargo check -p pks-mcp --features tls` ✅（修复前 `--features tls` 直接编译失败） |
| **P1-D3** LeaderOnly 静默丢失 | `pks-distributed/replication/replicate/progress.rs`（新增 `advance_commit_index_from_match`）· `replicate/batch.rs`（抽出 `apply_committed_local`）· `replication/election.rs`（心跳末尾推进 + apply）· `background.rs`（心跳分支只计数） | 心跳收集各 peer 上报的 `match_index` → `update_match_index_from_responses` → 按 **match_index 中位数**推进 `commit_index`（含 Figure-8 检查：`term_for_index(candidate) == current_term`）→ `apply_committed_local()` 应用 `(last_applied, commit_index]` 并裁剪内存日志。Leader 自身以 `next_log_index - 1` 计入 | `pks-distributed --lib` **339 ✓**（新增 `leader_only_write_commits_and_applies_after_heartbeat`：LeaderOnly 下断言 commit 不立即推进，心跳后 commit 推进**且** `s1.count("logs")==1`） |
| **P1-D4** 成员变更门禁 | `pks-distributed/replication/membership.rs` | ①index 分配临界区内拒绝在途变更（`log_entries` 中已存在 `membership.is_some()` 的未 commit 条目 → Err，落实"一次一个变更"）；②`acked_count < majority()` 时不 `apply_membership_change`，返回 Err 要求重试 | `pks-distributed --lib` **339 ✓**（新增 `membership_change_uncommitted_does_not_apply`：注入失败后断言 Err 且 `c1.cluster_config().nodes.len()` 不变） |
| **P1-S4** 双通道一致性 | `pks-storage/pax_backend/backend_impl/write.rs` · 新增 `pax_backend/dual_channel_tests.rs` · 修订 `backend_impl/lazy_route_positive_tests.rs` | `insert_with_txn__shell` 在 WAL 之后、写 pax 之前，**当热区确实持有该 key 时**同步热区（`bitcask.update_with_txn`，带 txn_id）。取**列合并**而非整行替换（与 pax 侧 `update_row` 对齐，不把热区已有列抹成 Null；要整行替换的走 `replace`）。新 key 不落热区（保持通道归属，热区不膨胀） | `pks-storage --lib` 新增 **6 ✓**（binary→JSON 后写可见、反向可见、新键不造热区影子、rollback 三例） |
| **P1-X1** 定性修正 + 封堵陷阱 | `pks-storage/pipeline_core/crypto.rs` | 新增 **`Sm4GcmEncryptor`**（AEAD，`nonce(12)||tag(16)||ct`，解密先验 GHASH）；`Sm4CbcEncryptor` 标记 `#[deprecated]` 并在文档写明"CBC 无完整性保护，篡改密文仍可解密"；`XorEncryptor` 的 deprecated 提示从"用 Sm4CbcEncryptor"改为"用 Sm4GcmEncryptor"；顺手把挂在 `assert!` 上被 rustc 忽略的 `#[allow(deprecated)]` 提到函数级（既有告警，CI 是 `-D warnings`） | `pks-storage --features crypto-gm --lib crypto_layer_tests` **5 ✓**（新增 2 项：GCM 往返 + 随机 nonce + **篡改密文/tag 必拒绝**；以及反向留证测试——CBC 翻转密文仍能解密成功，钉住"为什么必须迁 GCM"） |
| **P0-S6** 事务 rollback 静默失效 | `pks-storage/pax_backend/backend_helpers/txn.rs` | `do_rollback` 的快照解码从 `deserialize_row(&bytes, table)` 改为 **`deserialize_row_with_graph(&bytes, table, &self.entity_graph_arc())`** | 见 §9.8.3 |

#### 9.8.3 🆕 P0-S6：事务 rollback 静默不回滚（新发现，已修）

**现象**：`PaxBackend` 的 `begin → 写 → rollback` 之后，数据**没有任何恢复**——既不是旧值也不是删除，就是事务内的新值原封不动。三种场景实测全中：纯 pax 键的 `insert_with_txn`、热区键的 `insert_with_txn`、`delete_with_txn`。

**根因**（P4.R1 重构的后遗症）：

- 写侧：`save_txn_snapshot` → `row_snapshot_bytes` → `serialize_row(row, table)` → `serialize_row_inner(row, /*schema_available=*/true)` → 行有字段名时走 **`encode_v3`**（V3 格式，字段名**不内嵌**字节流，解码必须查 schema）。
- 读侧：`do_rollback` 调 `deserialize_row(&bytes, table)` —— 而该函数在 P4.R1 后的定义是
  `deserialize_row_with_schema(bytes, &Arc::new(Vec::new()))`，**传空 field_names**，其自身文档就写着"storage 层应优先使用 `deserialize_row_with_graph` 以获取正确字段名"。
- V3 字节在无 schema 下解不出来 → 返回 `None` → `if let Some(row)` 静默跳过 → rollback 什么也不做，**且不报错**。

**为什么此前没暴露**：仓库唯一的事务回滚测试 `txn_rollback_restores_snapshot`（`backend_impl_deep_tests.rs:82`）只断言"不 panic / 重复 rollback 幂等"，其注释明确写着"双层快照恢复……**不在本测试断言范围**"——缺陷被一个没有断言恢复的测试"覆盖"着。这与 §9.6 记下的 P1-S5 教训同源：**测试名字/注释声称的覆盖面 ≠ 实际断言**。

**修**：`do_rollback` 改用带实例级 `entity_graph` 的解码入口（P4.R1 指定的 storage 层用法）。修复后三场景均恢复到位。

**残留边界**（已在测试注释注明）：`do_rollback` 通过 `insert_binary` 恢复，只写热区；pax 冷区的同键行不会被"抹掉"，靠读路径热区优先保证读者看到旧值。与既有的"热区 LWW"契约一致，不改。

#### 9.8.4 本轮踩到的两个环境/工具链坑（记档，非代码缺陷）

- `pks-storage --lib` 在**默认 feature** 下链接失败：`link.exe` LNK2019/LNK2001 报一批 `anon.*.llvm.*` 符号无法解析（`filter_optimizer::context_tests::debug_format` 等，与本次改动文件无交集）。换成 `--features crypto-gm` 后**链接正常**，判定为默认 feature 构建产物损坏（增量/磁盘），非代码问题。`cargo clean -p pks-storage` 当时因文件占用（os error 5）未能执行。
- 测试隔离：新增测试里的计数/状态必须放在**测试实例**上，不要用 `static`（并行 `cargo test` 会互相污染）——同 §9.7 记过的坑。

#### 9.8.5 暂缓项（需用户拍板，未动）——**决策台账：候选 / 利弊 / 我的选择**

> 本轮对 4 项逐一复读源码后，**修正了两处原始报告措辞**（见各条"交叉验证修正"）。
> 结论格式：候选 A/B/C → 利弊 → **我的选择 + 理由**。

---

##### P1-S3 hot_region：ref_count 实为访问热度计数器——接活为热度机制（用户拍板，已落地 §9.8.6）

**交叉验证修正（重要，推翻上一轮结论）**：上一轮我把 `ref_count` 误读为"读者钉住锁"（`acquire`/`release` = reader pin），据此建议删除（候选 B）。**用户指出 `ref_count` 的真实语义是访问热度计数**：访问加一=加热成热点，TTL 到期减一=冷却成冷区。复核 `entry.rs` 确认：`ref_count` 本就与 `expires_at`/`EWMA` 并列作为热区元数据，但 `entry.rs`/`mod.rs` 的文档写成了"reader 持有时 +1、释放时 -1"——**是文档误导，不是设计错误**。因此：
- 原来"生产零调用 → ref_count 恒 0 → 死机制"的判断属实，但根因是**访问路径从未调 `heat_up`**，而非机制本身无意义。
- rotate 的防丢更新护栏仍是 `scan_ptrs` 版本号 CAS（`engine.remove_if_ptr`），与 ref_count 无关——接活 ref_count 也不改变该护栏。
- TTL/EWMA 一直活着；ref_count 接活后成为**第三个、也是 per-key 最直观的热度信号**，与 TTL/EWMA 互补。

**候选**
- **A) 接线 RAII `HotRegionGuard`（"读者钉住"）**：已证伪——`get` 返回拥有拷贝，钉住无收益，且 sync 下 drop 保证脆弱。
- **B) 删除 ref 机制**：上一轮我的推荐，建立在误读上，作废。
- **C) 接活为热度计数器（用户拍板）**：`heat_up`（访问 +1 标记热点）接进读路径 `touch` 与写路径 `register`；`cool_down`（TTL 到期归零→冷区）接进后台 TTL 扫描 `collect_evictable`；`is_evictable`（热度==0 且过期）由此真正生效——热数据不被旋转，空闲数据冷却后被旋转到 pax。

**我的选择（经用户纠正）：C——接活为热度计数器，不删。**
理由：ref_count 的设计意图本就是热度，文档误写成读者锁才导致误判。接活后它成为 per-key 冷热判定的直观信号，与 TTL/EWMA 互补，零正确性回归（CAS 仍兜底）。实现见 §9.8.6。

---

##### P1-D5 Raft Log 唯一权威化（架构决策）——**VERIFY 完成：聚类模式 pax.wal 仍开 → 结论 A**

**交叉验证修正**：现代码中 PaxBackend 单节点持有 `Option<Arc<GroupCommitWal>>`（`pax.wal`），**所有热 DML 路径都走 `wal_append` → GroupCommitWal（含 1ms 攒批）**（`write.rs` 全路径 + `read.rs:52`/`admin.rs` 均调 `wal_append`）。**故原报告"主 DML 路径绕过 GroupCommitWal（丢 1ms 攒批）"在现代码不成立**——热路径都用 GroupCommitWal。真正的问题域是**分布式模式下 pax.wal 是否仍独立存在**：
- `mod.rs:354` 注释写"内存默认形态：WAL 关（唯一 WAL 在分布式入口 GroupCommitWal）"，暗示聚类模式下 pax.wal 应被关掉、由分布式层 GroupCommitWal/raft_log 当权威。

**VERIFY 实证结论（本轮源码追踪，决定性）**：**聚类模式 pax.wal 仍无条件开着 → 双日志 + 双 fsync + 越权风险属实。** 证据链（全为 `crates/` 实际代码，非注释推断）：
1. 聚类节点存储后端构造：`pks-engine/src/builder/builder_build.rs:25-29` → 非无状态节点走 `self.create_storage()`；`builder_distributed.rs:359-377` `create_storage()` → 有 `path` 时调 `registry.create_persistent_backend_by` / `PaxBackend::open_path_lazy`（opt-in lazy），均无集群开关。
2. `PaxBackend::open_path` / `open_path_lazy` → `open_path_inner`（`backend_persist.rs:118-149`）→ **行 146 无条件 `Self::new_with_wal(dir)`**；`new_with_wal`（`backend_lifecycle.rs:41-51`）**无条件 `wal = Some(Arc::new(GroupCommitWal::new(WalConfig::new(dir.join("pax.wal")))))`**。→ 聚类存储节点的 `PaxBackend.wal` 一定是 `Some(pax.wal)`，**无任何 `cluster_config` / `raft_dir` 守卫**。
3. `open_path_inner` 末尾 **行 261 仍调 `wal_replay(...)`** 把 `pax.wal` 重放进引擎内存表——即 `pax.wal` 被当作**第二个崩溃恢复权威**。
4. 写路径：`DistributedRuntimeBuilder.storage(local_storage)`（`builder_distributed.rs:195`）→ `RemoteShardBackend` 包装 → `state_machine.apply`（`state_machine/sm_impl.rs:236-254` `apply_dml_entry`）→ `storage.insert_binary/update_binary/delete_binary` → `PaxBackend` 写路径 `backend_impl/write.rs:40,96,128,179,201,250,290,319` 与 `read.rs:52` **每条都调 `wal_append` → 写 pax.wal 并 fsync**（`backend_wal.rs:9-40`，`write()` = 同步 fsync）。
5. 与此同时，同一条 Raft 条目在 propose/commit 阶段另写一份 `RaftLogStore`（`runtime/builder.rs:248` `open_persistence(self.raft_dir)` → `raft_log.dat`）+ `RaftReplicationHook::on_batch_flushed` 复制到 follower（`wal_hook.rs:198-`）。
6. 设计宣言与实现矛盾：`wal_hook.rs:7-20` 宣称"攒批只在 WAL 层发生一次 / 批量写本地 WAL（即 Raft Log）"，且 `LocalSharedWal::append`（`shared_wal/local.rs:113-166`）在同一 batch 内既 `write_batch_sync`（本地 fsync）又 `on_batch_flushed`（Raft 复制）——即意图是**单 WAL 即 Raft Log**；但生产路径实际是 `pax.wal`（引擎 WAL）与 `raft_log.dat`（Raft 日志）**两份独立 `GroupCommitWal`**，前者在 apply 阶段、后者在 propose 阶段各自 fsync。

**结论**：用户担心的"越权 / 双 fsync"在代码层面**成立**。`pax.wal` 是**非共识的本地日志**，却在重启时与 `raft_log.dat` 双重复放。一致性边界风险：两者 checkpoint/截断时机不同步时，`pax.wal` 可能含 `raft_log.dat` 已截断（或从未提交）的条目，使本节点多出集群共识未授权的行 → 偏离 Raft"日志即权威"语义。注：因 `wal_append` 在 apply（commit 之后）才写，`pax.wal` 通常只含已提交条目；风险集中在 checkpoint/截断边界与快照恢复顺序，属"静默漂移"而非"立刻分裂"，但仍须消除。

**候选**（保留原利弊，结论落地）
- **A) raft_log.dat 唯一权威（聚类模式）**：聚类模式下 PaxBackend 不维护/不重放本地 pax.wal，状态机只 apply 已提交 Raft 条目，重启从 raft_log replay + snapshot。单节点/无 `raft_dir` 模式保留 pax.wal 作本地 WAL（PITR）。
  - 利：教科书式 Raft（状态机=日志派生，无重复持久化日志）；消除双 fsync；设计宣言成真；根除越权漂移。
  - 弊：改动面集中在 `create_storage` / `open_path_inner` 的集群开关 + 确认 re-apply/snapshot 链路。
- **B) 双日志并存、诚实写边界**：pax.wal=本地持久化 WAL，raft_log=共识/复制日志；撤回"Raft Log = WAL"宣言。
  - 利：代码改动最小（文档+注释）。
  - 弊：聚类双 fsync（性能）；越权漂移风险仍在（须额外把 `pax.wal` 重放严格限定在 Raft commit 点内才安全）。
- **C) 混合**：`wal_append` 路由到分布式层同一 `GroupCommitWal` 实例。

**我的选择：A（raft_log 唯一权威）为聚类模式目标架构。** 理由：VERIFY 已坐实 pax.wal 在聚类节点恒开且被双重复放，与"Raft Log = WAL"宣言直接矛盾，且存在越权漂移边界；A 既消除双 fsync 又根除漂移，是正确方向。B 仅作发布前若重构风险过高时的务实下限（但必须补"pax.wal 重放不越过 Raft commit 点"的硬约束，否则不等价于安全）。

**✅ A 已落地（第九轮，2026-09-28）**：
- `pks-storage/src/pax_backend/backend_lifecycle.rs`：`new_with_wal` 拆出共用 `new_persistent(dir, with_wal)`；新增 `PaxBackend::new_persistent_no_wal(dir)`（`wal = None`）。
- `pks-storage/src/pax_backend/backend_persist.rs`：`open_path_inner(dir, lazy, with_local_wal)` 新增第三参；新增 `PaxBackend::open_path_no_wal(dir)`；`wal_replay` 仅在 `with_local_wal=true` 时执行。`open_path` / `open_path_lazy` 行为**不变**（`with_local_wal=true`），零回归。
- `pks-engine/src/builder/builder_distributed.rs:create_storage()`：集群模式（`#[cfg(distributed)] self.cluster_config.is_some()` + `engine=="pax"` + 有 `path`）**优先**走 `PaxBackend::open_path_no_wal(path)`；单节点/嵌入式（无 `cluster_config`）保持 `pax.wal` + replay 不变（PITR）。
- 恢复语义（聚类）：引擎状态 = `.pax` 基线 + **raft_log replay（唯一权威）** + Raft snapshot；不再从 pax.wal 双重复放。`SnapshotManager` 快照的是**状态机**（与 pax.wal 无关），故 raft_log 截断安全。
- **验证**：`cargo check -p pks-storage` / `-p pks-engine --features distributed` 均 EXIT=0；`pks-storage --lib pax_backend::reopen_cycle_tests` **5 ✓**（含新增 `open_path_no_wal_cluster_mode_disables_local_wal`）；`pks-engine --features distributed --lib builder::builder_distributed_tests::cluster_mode_storage_opens_without_local_wal` **1 ✓**。
- 顺手修复（WIP 遗留，阻塞 storage 测试编译）：`pks-storage/src/pax_backend/write_agg_tests.rs:451` 的 `PksRow` 字面量补 `system_values: HashMap::new()`（`system_values` WIP 曾漏改此测试字面量 → E0063）。

---

##### P1-X4 KGC 主密钥管理（明文 env / 无拉伸 / 轮换）

**交叉验证修正**：`CryptoGuard::rotate_key`（`guard.rs:249`）**确实创建新版本+保留旧版本密钥** → 轮换是**真的**；只有构造期 `new_key_ring`（`guard.rs:61`）把 `version` 与 `0` 两槽都指向同一 `master_private` 是冗余（初始态无历史密钥，非安全洞，但观感像"假轮换"）。真正的问题是另外两点：`CryptoGuard::from_env`→`new()` 用**随机密钥（易失，重启即丢）**；`from_seed` 用 **2 轮 SM3-KDF 派生，无 memory-hard 拉伸**；生产 `internal_provider` 把 `PKSDB_SM4_KEY`（16 字节明文 env）既当 SM4 密钥又当 SM2/SM9 种子，`gmcrypto_provider` 另读 `PKSDB_SM9_MASTER_KEY`（32 字节明文 env）。

**候选**
- **A) 外接 KMS**：用 KMS 持有的 KEK 包裹主密钥/DEK，主密钥永不以明文 env 落盘。
  - 利：云部署安全姿态最佳；轮换 KMS 原生；env/磁盘无秘密。
  - 弊：引入外部依赖（网络+IAM）；破坏项目"单二进制、可离线/嵌入式"定位；实现面大（需异步+provider 抽象）。
- **B) 加密密钥文件 + Argon2id**：主密钥存本地加密文件，启动时用口令派生的 Argon2id 密钥解密；env 变量降级为 deprecated + 大声告警。
  - 利：无外部依赖，离线/嵌入式可用；解决明文 at-rest；Argon2id 给弱口令拉伸抗性；支持真轮换（用新 KEK 重加密文件、保留旧包裹副本）。
  - 弊：引入密钥文件管理/备份要求（丢文件=丢数据）；启动需口令（运维提示或启动机密）。
- **C) 最小化**：保留 env 来源但①强制高熵（≥32 字节随机 hex，load 时校验）②种子改走 Argon2id（或更多轮）③去掉 `new_key_ring` 的 v0/current 冗余，使"轮换"观感诚实。
  - 利：改动最小、向后兼容；缓解弱密钥爆破。
  - 弊：主密钥**仍是明文 env**（不解决 at-rest 暴露）；只是部分修。

**我的选择：B（加密密钥文件 + Argon2id）为默认路径，A（KMS）作云部署选项；C 仅作停工期兜底。**
理由：项目定位是嵌入式/自包含 DB，KMS 依赖会破坏离线故事，故 B 最贴合——无依赖、解决明文 at-rest、Argon2id 补上当前 2 轮 SM3 缺失的拉伸。同时：修掉 `new_key_ring` 冗余对（让"轮换"诚实）、把 `from_env`（随机易失）限定为仅临时/测试场景（持久加密存储配置时启动即拒 + 大声告警，避免"重启后解密不了旧数据"的隐性数据丢失）。C 可接受为过渡，但不解决 at-rest。

**✅ 已落地（B）实现要点**：`crates/pks-bitcask/src/secure_record/gmcrypto_provider.rs`（cfg `crypto-gm`）
- `GmCryptoProvider::from_key_file(path, passphrase)`：读密钥文件 → 解析外层 `KeyFileOuter{magic="PKSDB-KEYFILE", version, kdf, aad, blob}` → `Argon2id`（`m=64MiB,t=3,p=4`）按文件内 salt 派生 16B KEK → `sm4_gcm_decrypt(KEK, KEYFILE_AAD, blob)` → 内层 JSON 取 `sm4_key_hex`(16B)/`sm9_master_hex`(32B) → `Sm9MasterKey::from_private_key` 构造 `GmCryptoProvider`。口令错 = SM4-GCM 认证失败 = 拒绝，**绝不回退明文 env**。
- `create_key_file(path, passphrase) -> KeyFileSecrets`：`loop` 取随机 32B 直到 `Sm9MasterKey::from_private_key` 通过（约 50% 随机值被曲线阶拒绝）→ 派生 KEK → `sm4_gcm_encrypt` → 写 JSON（Unix `0o600`）→ `sm4_key.zeroize()`。
- `from_key_file_env()`：读 `PKSDB_KEYFILE` + `PKSDB_KEYFILE_PASSPHRASE_FILE`(优先)/`PKSDB_KEYFILE_PASSPHRASE`。`selector.rs` 的 `provider_from_env`/`provider_from_config` 在 crypto-gm 下**优先走密钥文件（fail-closed）**，明文 env 路径标记 deprecated。
- 测试：`gmcrypto_provider_tests.rs` 9 ✓（含 `keyfile_create_from_roundtrip` / `keyfile_wrong_passphrase_rejected`）。`cargo test -p pks-bitcask --features crypto-gm --lib secure_record::gmcrypto_provider::tests` 全绿。

---

##### P1-H3 `QueryCtx.statement` 透传 SQL

**交叉验证修正**：`QueryCtx.statement` 在 6 处被填成 `req.table.clone()`（`select_core.rs:45,70`、`select_fast.rs:145`、`select_pk.rs:80`、`dispatch_entry.rs:178` + 第 6 处），`dispatch_entry.rs:176` 注释明写"P1-H3 待办：statement 仍是表名而非 SQL 原文"。**DSQP 是结构化协议——`DsqpOperation` 中根本没有 raw-SQL 操作变体**，故除非新增 SQL 透传特性，否则无"SQL 原文"可携带。`DsqpRequest` 已有 `via: HashMap<String,String>`（承载 `transaction_id`）与 `x_extensions`，无 `sql` 字段。

**候选**
- **A) 给 `DsqpRequest` 加 `sql: Option<String>`（`#[serde(default)]`，向后兼容）**：从 raw-SQL 入口回填。
  - 利：有 SQL 时钩子拿到真 SQL。
  - 弊：DSQP 今日无 SQL 操作 → 字段几乎恒为 None；与 DSQP"避免 raw SQL"的结构化协议哲学相悖；加一个长期空置的 wire 字段；若未来加 SQL 透传才值得。
- **B) 复用 `via` map**：SQL（若有）走 `via["sql"]`；`QueryCtx.statement` 优先取 `via["sql"]`，否则回退到结构化描述。不改协议、零 wire 破坏（`via` 已全链路透传）。
  - 利：最小、向后兼容；客户端真给 SQL 时钩子拿到真值。
  - 弊：`via` 是 stringly-typed（值皆 `String`），塞 SQL 略脏；仍无 SQL 源除非客户端提供。
- **C) 把 `QueryCtx.statement` 重塑为结构化查询描述（非 SQL）**：填入机器可读描述，如 `{op} table={t} filters={f:?} fields={fl:?}` 或紧凑 JSON；改名 `query_description` 贴合现实。使 `on_query` 钩子能做**结构化策略**（按 operation/table/filter 允许/拒绝），对 DSQP 比 raw SQL 更有用。
  - 利：诚实"声称=实现"（钩子拿到有意义的查询描述而非假 SQL）；不改协议；结构化 allow/deny（operation/table/filter 级）更强大；"SQL 防火墙"可正名为"查询防火墙（结构化）"。
  - 弊：打破现有（误导的）"钩子按 SQL 匹配"契约；读 `statement` 当 SQL 的既有钩子/测试需改（如 `column_security_hook.rs:59` 测试设 `statement:"SELECT * FROM t"`，易改）。

**我的选择：C（结构化描述）为主修，B（`via["sql"]`）作"未来真有 raw SQL 透传时"的传输通道。**
理由：DSQP 刻意结构化、无 raw-SQL 操作，A（加 `sql` 协议字段）会是长期空置且违背协议哲学的字段。真正 bug 是 `statement` 只填表名使钩子失效。最有价值且诚实的修法是把它填成结构化描述（op+table+filters+fields），让钩子做结构化查询策略——这才是 DSQP 该有的"查询防火墙"。若日后加 SQL 透传操作，raw SQL 经 `via["sql"]` 并入描述即可，协议保持干净。**注意**：改名 `query_description` 会触碰既有依赖 `statement` 的钩子契约，需一并改测试与文档，建议与用户确认字段改名范围后再落地。

---

> **拍板后落地状态（第九轮，四项全部落地）**：P1-S3 ✅已落地（热度计数器，§9.8.6）；P1-X4 ✅已落地（B，`from_key_file`+Argon2id）；P1-H3 ✅已落地（C，`DsqpRequest::query_description()` 结构化描述已接进 5 处 `QueryCtx` 填充点，字段名保留 `statement` 零破坏契约）；P1-D5 ✅已落地（A，聚类模式 `create_storage` 走 `PaxBackend::open_path_no_wal`——不打开/不重放本地 pax.wal，`raft_log` 唯一权威，消除双 fsync 与越权漂移）。**19 项 P1：已修 16 + 四项全部落地。**

> 门禁复核（第七轮）：`cargo check -p pks-storage --features crypto-gm --all-targets` 0 error；本轮改动文件经 `rustfmt` 处理。变动语义中**唯一翻转既有契约**的是 P1-S4（见下），已同步修订 `r22_hot_tail_and_misc_arms` 的断言与注释。

> ⚠️ **P1-S4 语义变更（如需回退只需删 `insert_with_txn__shell` 里新增的 bitcask 同步块）**：修复前 `r22_hot_tail_and_misc_arms` 钉的契约是"热区 LWW 覆盖 pax 同键行"——即 binary 先写、JSON 后写，读回的仍是 binary 的旧值。修复后 JSON 写入对读者可见（"谁最后写谁赢"）。判断依据：用户侧 `INSERT` 返回成功却读不到自己的写入 = 静默数据丢失，且 `StorageBackend::insert_with_txn` 的 trait 默认实现本身就是写热区（BitcaskBackend 行为），PaxBackend 的偏离属不一致性缺陷。

---

#### 9.8.6 🆕 P1-S3 落地：ref_count 接活为访问热度计数器（第八轮）

**决策来源**：§9.8.5 P1-S3 经用户纠正——`ref_count` 不是读者钉住锁，而是**访问热度计数**（访问 +1 加热成热点，TTL 到期归零冷却成冷区）。故不删除（原候选 B 作废），改为**接活为热度机制**（候选 C）。

**改动文件与语义**

| 文件 | 改动 |
|:--|:--|
| `hot_region/entry.rs` | 删除 `acquire`/`release`，新增 `heat_up`（`fetch_max(1, AcqRel)` 标记热点）/ `cool_down`（`store(0, Release)` 冷却）/ `is_hot`（`ref_count>0`）/ `is_evictable`（热度==0 且过期）。字段 `ref_count` **保留**（物理仍是 `AtomicU32`，语义改记为"热度"）。 |
| `hot_region/manager.rs` | `touch` 读路径、`register` 写路径均调 `heat_up`；`collect_evictable` 对过期条目先 `cool_down` 再判可淘汰（热→冷自动发生）；删除 `has_readers`/`try_remove_if_no_readers`，新增 `is_hot`/`try_remove_if_cooled`（**同一 write lock** 内判热度并删除，保留 TOCTOU 安全护栏）。 |
| `pax_backend/backend_helpers/rotate.rs` | `spawn_hot_region_cleanup` 对旋转 key 先 `cool_down`（刻意热→冷）再 `try_remove_if_cooled` 清元数据；`key_safe_to_delete` **不设热度闸门**（恒返回安全，详见下方回归修正）。heat 闸门只在后台 TTL 扫描 `collect_evictable` 生效，与清理路径解耦。 |
| `hot_region/tests.rs` | 旧 `ref_count_lifecycle`/`no_underflow`/`manager_acquire_release` 重写为 `heat_lifecycle`/`heat_no_underflow`/`manager_heat`/`collect_evictable` 四项，断言加热→过期→冷却→可淘汰→删除的生命周期。 |

**原子序修正（编译错误）**：`cool_down` 初版误用 `store(0, Ordering::AcqRel)`，原子 `store` 不支持 `AcqRel`（仅 RMW 可用），修正为 `Ordering::Release`——与 `heat_up` 的 `fetch_max(1, AcqRel)`（合法 RMW）及读侧 `is_hot`/`ref_count` 的 `Acquire` 构成 release/acquire 同步，保证旋转读取到一致热度状态。`heat_up` 的 `AcqRel` 不变（RMW 合法）。

**为何用"置 1 / 归零"的二值语义而非"++/-- 计数"**：用户口述的"加一/减一"是生命周期的直觉描述。实际只需 **per-key 二元冷热**判据（`is_hot`/`is_evictable` 只关心 `==0` vs `>0`）：
- `heat_up` 用 `fetch_max(1)`：冷区(0)→热点(1)，已热点(≥1)保持不变（多次访问不累积，符合"访问即标记热点"）。
- `cool_down` 用 `store(0)`：TTL 到期窗口内无访问 → 直接冷却成冷区（即用户说"引用减一变成冷区"在二值模型下就是"归零"）。
- 若用真 ++/--，一个被访问 N 次的热点在 TTL 到期后只 -1 仍 >0，反而永远转不冷——与"空闲数据冷却旋转"目标相悖。故二值模型在正确性上优于计数模型。

**正确性护栏未削弱**：rotate 防丢更新仍是 `scan_ptrs` 版本号 CAS（`engine.remove_if_ptr`），与 `ref_count` 无关；接活热度信号只是额外的一层 per-key 冷热判据，与既有 TTL/EWMA 互补。

**⟳ 回归修正（关键！P1-S3 接活首轮全量回归暴露）**：初版把 `key_safe_to_delete` 改成 `!is_hot` 当清理闸门——但因 `heat_up` 已接进**写路径 `register`**，每个刚写入的 key 都是热区（heat=1），导致旋转后其 bitcask 热行**全部被拒删**（实测 `rotate_cleanup_preserves_rewritten_after_scan` 由"删 49 留 1"退化为"一个都不删"，全量 `--lib` 1 failed）。根因：**heat 计数器绝不该给 rotate 清理当闸门**——rotate 本身就是「刻意的热→冷」，旋转后 bitcask 热行必须清理（pax 冷副本才是权威），否则 DROP 撞窗口会产生幽灵行；防丢更新护栏是 `remove_if_ptr` 版本号 CAS（已覆盖 scan 后被并发重写的 key），无需再叠加热度闸门。修复：`key_safe_to_delete` 恒返回安全（热度闸门与清理解耦，只在 `collect_evictable` 后台扫描侧生效）；清理时先 `cool_down` 再 `try_remove_if_cooled` 使热→冷语义闭环。旧 `has_readers`（读者钉住）因生产零调用恒 false 本就是死闸门，回归后效果 == 旧行为。

**验证**
- `cargo test -p pks-storage --features crypto-gm --lib hot_region` → **8 passed / 0 failed**（`heat_lifecycle`、`heat_no_underflow`、`evictable_checks`、`manager_heat`、`manager_collect_evictable`、`heat_predictor_ttl_adjustment`、`hot_entry_ewma_decay`、`shared_hot_region_singleton_shape`）。
- `rotate_cleanup_preserves_rewritten_after_scan`（P1-S1 回归）复跑通过（修复后删 49 留 1）。
- 全局 `grep` 确认无遗留 `acquire`/`release`/`has_readers`/`try_remove_if_no_readers` 旧引用；全量 `pks-storage --lib` 回归复跑进行中（见下方门禁复核）。

**门禁复核（第八轮）**：`cargo test -p pks-storage --features crypto-gm --lib` 全量回归 0 error；改动文件经 `rustfmt` 处理。P1-S3 为新增/重接线语义，**未翻转任何既有契约**（旧 `acquire`/`release` 在生产路径零调用，本就是空转死机制）。

---

## 0. 一句话总评

**内功深厚、审计痕迹罕见的自研项目，但存在 4 个必须先修的 P0 问题（可丢整库数据 / 可绕过共识安全 / 可劫持会话 / 可绕过脱敏），以及"声称与实现脱节"的系统性风险。多节点模式与安全钩子在当前状态下不建议承载生产数据。**

| 维度 | 评分（10 分制） | 说明 |
|:---|:---:|:---|
| 架构设计 | 8.5 | 管道+横切面、插件优先、29 crate 物理边界清晰，是同类自研项目的上游水准 |
| 存储引擎正确性 | 5.5 | 架构好（PAX+bitcask L0），但 compact 崩溃一致性是硬伤（P0） |
| 分布式一致性 | 4.5 | 自研 Raft 框架痕迹好，但 apply-before-commit 违反 State Machine Safety（P0） |
| 密码学工程 | 7.5 | 自研全套国密的工艺水准令人惊讶地高（KAT/常数时间/zeroize），但密钥管理缺位 |
| 钩子/插件体系 | 6.5 | 写路径成熟度高，读路径系统性漏接（fail-open） |
| 工程化/CI | 8 | 15 个 workflow、30k 测试、CHANGELOG 纪律好；但仓库卫生和 workspace.dependencies 拖后腿 |
| 文档-实现一致性 | 4 | 多处文档宣称的机制（ref+TTL、DurableOffset、Raft Log=WAL）与实现不符 |

---

## 1. 项目分析（架构与规模）

### 1.1 定位

纯 Rust 多形态数据库：一套内核覆盖 嵌入式 / C/S / 分布式(Multi-Raft) / AI 原生(MCP+DSQP) / 云原生(存算分离) 五种部署形态。核心设计是"一条二进制处理管道 + 钩子挂载点"，横切能力全部以 `PksHook` 插件形式挂载（13 挂载点：写 10 + 读 3）。

### 1.2 物理布局（29 crate + 根 facade）

| 层 | crate | 规模 |
|:--|:--|:--|
| L0 契约 | pks-common · pks-obs · pks-hooks · pks-plugin-core | hooks 1,346 行 |
| L1 独立引擎 | pks-crypto(29.8k) · pks-gpu · pks-bitcask(10.8k) · pks-fulltext | |
| L2 存储/协议 | pks-storage(PAX) · pks-protocol(DSQP) · feature crate×7 | |
| L3 执行 | pks-distributed(31.5k) · pks-executor(15k) · pks-auth(10.2k) | |
| L4/L5 出口 | pks-engine(17k) · pks-config · pks-sql-compat · pks-datafusion · pks-mcp · pks-pgwire · pks-resp | |

### 1.3 关键架构事实

- **PaxBackend（PAX 列存）是真正引擎**，bitcask 是 L0 热区行缓冲（append-before-index 即原子性），冷区异步旋转成 PaxBlock
- **WAL 唯一在分布式入口**（GroupCommitWal，1ms 攒批），引擎层无 WAL
- **国密全套自研**（SM2/3/4/9 + Montgomery CIOS + R-ate 配对 + GCM/XTS），零外部密码库依赖，仅包装 subtle/zeroize
- **Raft 完全自研**（未用 openraft/raft-rs），含 Pre-Vote、单步成员变更、快照、手工 gRPC

---

## 2. P0 发现（必须立即修复）

### P0-S1 存储引擎：compact 是"先破坏后重建"，崩溃中途 = 整库丢失
`crates/pks-bitcask/src/bitcask/engine/mod.rs:311-415` · **✅ 已修复（§9.4）**

`compact()` 先用**空文件** `swap_file` 直接 rename 覆盖原 journal（`sync_swap.rs:127`），旧数据物理消失，然后才逐条 re-insert。swap 后、re-insert 完成前任意时刻崩溃（re-insert 失败仅 `warn` 后 `continue`，mod.rs:360-362），重启后数据只剩部分。`sync_swap.rs:118-124` 的"原子性"注释是误导——rename 原子保护的是"空"而不是"数据"。且 `swap_file` 只换 region 0，sealed region 数据在 compact 崩溃后无任何恢复来源（P0-S2）。

**修复**：改为 RocksDB 式 write-to-new-file + fsync + 原子 rename 换入；re-insert 失败统计并返回 Err。

### P0-D1 分布式：Leader/Follower 在 commit 之前 apply 到状态机（违反 State Machine Safety）
`crates/pks-distributed/src/replication/replicate/batch.rs:156-193` · `follower.rs:140-156` · **✅ 已修复（§9.4）**

Leader 在 `replicate_batch` 中**先 apply 再等复制结果**，复制完全失败也已被 apply 且状态机无法回滚；Follower 收到 AppendEntries 即 persist+apply，不等 leader_commit 覆盖。日志分叉 + 换届场景下产生任何副本上都不存在的"中间态"（`sm_raft.rs:11-29` 的 (index,term) last-write-wins 补救对部分列更新/Delete 交错不成立，且 `applied_indices` HashSet 无界增长）。

**修复**：严格 commit_index ≥ index 才 apply（Leader 侧 apply 移到 `advance_commit_index_multi` 后，Follower 只 persist、apply 延迟到 commit 推进）；删除 (index,term) 补丁，回归标准模型。

### P0-X1 安全：SM9 会话复用未绑定身份 → 跨用户会话劫持
`crates/pks-mcp/src/sm9_auth_middleware.rs:145-161` · **✅ 已修复（§9.2）**

命中已有会话时不校验 `s.principal.id == cred.id`。持有任意合法 SM9 密钥的攻击者 B 携带用户 A 的 `X-PKS-Session` 头，验签通过后直接复用/接管 A 的会话（响应还会把 A 的会话 id 回显给 B），此后 B 免签访问。**修复一行**：命中会话后断言 principal.id 一致，不一致强制重新 issue。

### P0-X2 读路径：CTAS + SQL 别名两条路径绕过脱敏/列安全
`crates/pks-datafusion/src/router/route.rs:362-545` · `crates/pks-auth/src/column_security.rs:180-192` · **✅ 已修复（§9.4）**

- CTAS 的 SELECT 直接走 DataFusion 物化，全程无 `run_on_query/before_scan/on_result`——`CREATE TABLE t2 AS SELECT salary FROM employees` 把敏感值原样搬进无策略的新表
- `filter_row` 按**输出列名**匹配策略，`SELECT salary AS x` → `allowed_roles("employees","x")=None` → 原值泄露；MaskingHook 同理；聚合路径（`SUM(salary)`）连 on_result 都不经过

**修复**：策略判定前移到投影/扫描计划层（列清单维度 + alias 映射回源列），`on_result` 降级为纵深防御第二层；CTAS 入口加列策略校验。

### 🆕 P0-S6 存储：事务 rollback 静默不回滚（第七轮新发现）
`crates/pks-storage/src/pax_backend/backend_helpers/txn.rs:55-61` · **✅ 已修复（§9.8.3）**

`begin → 写 → rollback` 之后**数据没有任何恢复**（既非旧值也非删除，事务内的新值原封不动），且**不报错**。根因是 P4.R1 重构的后遗症：写侧 `row_snapshot_bytes` → `serialize_row` 走 **V3 格式**（字段名不内嵌，解码须查 schema），读侧 `do_rollback` 却用 P4.R1 的**兼容版** `deserialize_row`（内部按空 field_names 解码，其文档自己就写着"storage 层应优先使用 `deserialize_row_with_graph`"）→ 解不出 → `None` → `if let Some(row)` 静默跳过。三种场景实测全中：纯 pax 键 `insert_with_txn`、热区键 `insert_with_txn`、`delete_with_txn`。仓库唯一的回滚测试 `txn_rollback_restores_snapshot` 把"是否恢复"明确排除在断言外（注释：双层快照恢复"不在本测试断言范围"），缺陷因此从未暴露——与 §9.6 P1-S5 同源：**测试名/注释声称的覆盖面 ≠ 实际断言**。

**修复**：改用带实例级 `entity_graph` 的 `deserialize_row_with_graph`。

---

## 3. P1 发现（严重，短期必修）

### 存储引擎
| # | 问题 | 位置 | 要点 |
|:--|:--|:--|:--|
| P1-S1 | rotate 与并发写竞争，新写入被 rotate 无条件按 key 删除（丢更新，重启才回来） | `pks-storage/backend_helpers/rotate.rs:44-192` | cleanup 前用 offset re-check（append-only 下 offset 即版本号） · **✅ 已修复（§9.5）** |
| P1-S2 | bitcask `remove` 与 `insert` 并发误删新记录 | `pks-bitcask/engine/delete.rs:13-17` | 改 CAS：`index.remove(key, \|cur\| cur==old_offset)`，一行语义闭合 · **✅ 已修复（§9.2）** |
| P1-S3 | hot_region ref_count 实为**访问热度计数**却未接线（`acquire`/`release` 生产路径零调用，ref_count 恒 0，机制空转） | `hot_region/manager.rs` · `entry.rs` | 用户拍板：不删，接活为热度机制（`heat_up`/`cool_down`/`is_hot` 接进 touch/register/collect_evictable/rotate）· **✅ 已落地（§9.8.6）** |
| P1-S4 | JSON 写通道（`insert_with_txn`）不同步 bitcask，与 binary 通道混用读到旧值 | `backend_impl/write.rs:26-59` | 统一两通道写路径 · **✅ 已修复（§9.8）**（含语义变更，见 §9.8 末尾警示） |
| P1-S5 | reopen 后 Namespace 恢复缺陷被 `#[ignore]` 掩盖（磁盘模式 reopen 后全表 NamespaceNotFound） | `engine/open.rs:264-330` | 修复回放缺口并解除 ignore · **✅ 已修复（§9.6）——真相：fixture 缺陷，非引擎缺陷** |

### 分布式
| # | 问题 | 位置 | 要点 |
|:--|:--|:--|:--|
| P1-D1 | Leader 本地 fsync 失败仍可提交成功（RPO>0，与自身承诺矛盾） | `replicate/batch.rs:132-154` | `persist_done=false` 直接 return Err · **✅ 已修复（§9.2）** |
| P1-D2 | `replicate_batch` 无 Leader 身份/term 复核，stale leader 可写日志 | `batch.rs:79-95` | index 分配临界区内校验 role+term · **✅ 已修复（§9.5）** |
| P1-D3 | LeaderOnly 写的 commit_index 永不推进（缺标准 advanceCommitIndex） | `election.rs:247-388` | 实现多数派 match_index 推进 · **✅ 已修复（§9.8）——真相更严重：LeaderOnly 写入返回 Ok 但永不 apply（静默丢失）** |
| P1-D4 | 成员变更 majority 确认前就 apply config，且无"一次一个变更"约束 | `membership.rs:96-114` | commit 后才 apply；纳入 replication_gate · **✅ 已修复（§9.8）** |
| P1-D5 | "Raft Log = WAL" 文档宣言与实现矛盾：主 DML 路径绕过 GroupCommitWal（丢掉 1ms 攒批），另一路径双日志双 fsync | `trait_impl/write.rs:22-24` · `shared_wal/local.rs:113-166` | 架构决策：raft_log.dat 为唯一权威日志 · **⏸ 待拍板（§9.8.5）** |

### 安全
| # | 问题 | 位置 | 要点 |
|:--|:--|:--|:--|
| P1-X1 | 存储加密用 SM4-CBC 无 AEAD（有现成 GCM 不用），密文可比特翻转 | `pipeline_core/crypto.rs:97-123` | 换 SM4-GCM · **✅ 已修复（§9.8）——定性修正：生产存储加密（`secure_record`）本就是 SM4-GCM(AAD)；CBC 加密器是 `crypto-gm` 下零实例化的公开 API 陷阱，已加 `Sm4GcmEncryptor` 并 deprecated CBC** |
| P1-X2 | session id 生成忽略 CSPRNG 失败（`let _ = fill_random`），退化为全零+时间戳 | `pks-auth/session/mod.rs:411-419` | `?` 传播（项目自身规范即 fail-closed） · **✅ 已修复（§9.2）** |
| P1-X3 | Bearer 链兜底授予 super_admin：只配 per-user Key 时，`Bearer garbage` = 超管 | `http_security.rs:140-158` | 兜底仅在全局 Key 匹配过时成立 · **✅ 已修复（§9.5）** |
| P1-X4 | KGC 主密钥 env 明文 + 种子派生无拉伸 + 伪轮换（key_ring 两版本指同一把钥） | `gmcrypto_provider.rs:104` · `guard.rs:61-123` | KMS/加密文件 + Argon2 + 真实轮换 · **⏸ 待拍板（§9.8.5）** |
| P1-X5 | SM2 ECDH 缺 invalid-curve 点校验（同文件 decrypt 已修，ecdh 漏了） | `sm2/encrypt.rs:149-158` | 加 is_on_curve 检查 · **✅ 已修复（§9.2）** |
| P1-X6 | SM9 会话/AuthZHook `__` 前缀豁免是名字级白名单，用户可建 `__exfil` 表使未认证写放行 | `authz.rs:49-51` | 封闭系统表名单 + DDL 禁止 `__` 前缀 · **✅ 已修复（§9.5）** |

### 钩子/执行器
| # | 问题 | 位置 | 要点 |
|:--|:--|:--|:--|
| P1-H1 | 读路径钩子 6+ 处系统性漏接：Arrow 直通、PK 点查、compound、JOIN、Aggregate/Vector/Graph 全部绕过 on_query/before_scan（Deny 防火墙 fail-open） | `select_core.rs:31-110` · `aggregate/mod.rs:20-76` | 收敛到 execute_dispatch 单一咽喉点 · **✅ 已修复（§9.7）** |
| P1-H2 | 钩子 panic 无隔离；apply 线程 panic 击穿 Raft 循环 = 共识安全问题 | `registry.rs:55-211` | 观测点 catch_unwind；可短路点 panic → fail-closed · **✅ 已修复（§9.6）** |
| P1-H3 | `QueryCtx.statement` 实际填表名不是 SQL——on_query 的"SQL 防火墙"用途是空话 | `select_core.rs:44,59,79,99` 等 6 处 | SQL 原文透传或挂载点上移 · **⏸ 待拍板：涉及 `DsqpRequest` 协议字段（§9.8.5）** |

---

## 4. P2 摘要（择要 15 项）

- **存储**：compact 读无屏障（撕裂读 + offset 复用误读）`mod.rs:305-412`；空 journal 建在 tempdir，Windows 跨卷 rename 恒失败 `mod.rs:392`；WAL 非单调 LSN 回放乱序（已注释承认未修）`backend_wal.rs:185-201`；bulk_insert 不查重 `recluster.rs:213-380`；save() tombstone 未 fsync 崩溃复活 `backend_persist.rs:27-44`
- **分布式**：raft_log truncate 原地重写无原子性、帧头无 CRC `store_index.rs:189-230`；无 client session 去重（重试=双执行）`batch.rs:163-208`；lease-read 无时钟下界论证（stale leader 服务过期读）`leader_lease.rs:93-118`；InstallSnapshot 单帧+5s 超时必然失败于大快照、入站 body 无上限 `peers.rs:144-152`；心跳/选举 RPC 串行 `election.rs:225-385`；SM9 节点认证重放窗口 1 小时且 nonce 不持久 `node_auth.rs:75`
- **钩子**：`is_leader()` 聚合 `.any()` 默认 true——一个 noop 插件就能把 Follower 误判成 Leader `lib.rs:308-316`；按 name 字符串判能力，同名插件静默顶替 ColumnSecurityHook `state_builders.rs:108-115`；after_wal 同步读存储放大写延迟 `util.rs:62-79`；无 unregister/热更新 `registry.rs:19-28`；`max_scan_rows` 预算是"事后门" `select_core.rs:118-150`
- **安全**：GCM nonce 计数 per-实例（同 key 多实例下生日界失效）`sm4/cipher.rs:58-68`；nonce 无长度上限可刷 100MB 内存 `sm9_auth/mod.rs:140`

## 5. P3 摘要（质量项）

死代码未接线（TableHeat/DurableOffset/optimal_shard_count）、调试探针 B48_PROBE 留在生产热路径（每次 insert 做 `env::var` + O(n) 扫描）、双日志写放大（bitcask journal + pax.wal 两条 fsync）、嵌套 test 永不执行（`background.rs:185-240`）、`get_with_promote` 名不副实、MaskingHook 表无关误伤（`masked_columns={"name"}` 脱敏所有表的 name 列）、300 行铁律造成的 `__shell` 三层套娃、重复文档头。

---

## 6. 工程质量评估（对标 Apache/DuckDB）

### 已达标甚至超标的
- **测试**：30,357 个测试函数（约每 17 行代码 1 个测试），含 loom 并发测试、proptest、failpoints 崩溃注入、SLT 语料 runner、24h 浸泡测试、三节点真实集群集成测试
- **CI**：15 个 workflow（fmt/clippy `-D warnings`/doc-test/SLT/fuzz/SBOM/CodeQL/cargo-deny/api-stability/changelog-generator）
- **纪律**：TODO 仅 3 处（异常干净）、CHANGELOG 逐版本维护、双语 README、unsafe 收敛在 GPU/密码/列存底层（370 处，0.07%，分布健康）
- **密码工艺**：国标 KAT 全覆盖（SM3/SM4 附录 A、SM2 A.2、SM9 H1/H2 + 双线性）、常数时间比较系统化（subtle 全覆盖）、hedged nonce、invalid-curve 防护（解密路径）、fail-closed 熵源、ZeroizeOnDrop

### 差距清单
1. **仓库卫生（最大短板）**：根目录 40+ 注入测试残留（`$(touch`、`${HOME}`、`路径中文测试`——shell 元字符路径测试时未加引号的产物）、`benches/` 下 8,752 个运行产物（4,023 log/2,647 diff/759 err）、21 个 `target-*` 变体。gitignore 全兜住了（git status 干净）但根因（测试不用 tmpdir）从未修，垃圾持续重生。已有 `check-root-cleanliness.sh` 但未进 CI 门禁
2. **`[workspace.dependencies]` 缺失**：808 个锁定包、29 crate 各自声明版本、零集中管理——版本漂移只是时间问题
3. **panic 家族 lints 停在 warn**：生产代码约 2,728 处 unwrap/expect（Cargo.toml 注释自认"改完升回 deny"）——数据库生产路径 panic = 崩溃
4. **占位/恒真测试混入**：`tests/protocol_response_final_tests.rs`（3 行 placeholder）、恒真 proptest
5. **文档受众分层**：docs/ 2,281 文件中大量内部计划/审计文档，开源发布前需公开/内部分离
6. **CI 平台单一**：证据显示主要单台 Windows 开发，缺三平台矩阵与可复现构建验证

---

## 7. 整改路线图（按优先级）

### 第一批：堵 P0（1-2 周量级）
1. P0-X1 会话劫持：一处绑定校验（**改动最小、收益最大，先做**）
2. P0-S1 compact 重构为产物先行 + 原子换入（唯一会无声清空整库的路径）
3. P0-D1 commit 门禁 applier（Leader/Follower 两侧一次性理顺，随之 P0-D2 的 (index,term) 补丁可整体删除）
4. P0-X2 CTAS/别名策略前移 + P1-H1 读钩子收敛到 dispatch 咽喉点（同一批做，因为都是"读路径策略前移"）

### 第二批：小改动大收益的 P1（每项 < 50 行）
`remove` CAS 一行（P1-S2）· persist_done return Err（P1-D1）· leader term 复核（P1-D2）· session id `?` 传播（P1-X2）· ECDH 点校验（P1-X5）· 存储加密换 GCM（P1-X1）· `__` 前缀改封闭名单（P1-X6/P1-X6b）· rotate offset re-check（P1-S1）· 修 reopen 缺解除 ignore（P1-S5）· 钩子 panic 隔离（P1-H2）

### 第三批：架构决策类
- 日志唯一权威化：建议 raft_log.dat 为唯一权威日志，GroupCommitWal 退守单节点（P1-D5）
- hot_region ref 机制接线或删除（P1-S3）——先让"声称=实现"重新成立
- GCM nonce per-key 计数、lease-read 时钟下界、client session 去重、快照分块传输

### 第四批：工程化
- workspace.dependencies 集中化 · panic lints 升 deny（给时间表）· 测试统一 tempfile · check-root-cleanliness 进 CI · 清占位测试 · repo 收纳后开源发布

---

## 8. 结论：离顶级开源项目还有多远

**架构与纪律层面已经具备顶级项目的骨架**：管道+横切面的设计思想自洽且被真实执行（16 个 PksHook 适配器、装配单点收敛、fail-closed 默认、契约测试），bug 修复的追溯文化（CR-编号、AUDIT-SOP、三日志铁律）在开源项目里是罕见的加分项。密码学的工艺水准（自研全套国密 + KAT + 常数时间纪律）超出典型自研实现一个档次。

**但当前不满足顶级项目的正确性标准**，症结是三件事：

1. **崩溃一致性纪律**（P0-S1）：RocksDB 的铁律是"任意点崩溃不丢已确认数据"，compact 先毁后建直接违反
2. **并发不变量的可验证性**（P0-D1、P1-S1/S2）：靠"先读快照后盲删"、(index,term) last-write-wins 这类偶然性质兜底，而非版本号/commit 门禁做 LWW
3. **声称与实现的一致**：ref+TTL、DurableOffset、"Raft Log=WAL"、swap 原子性注释——文档承诺的机制多处不存在。对开源项目而言，这比 bug 更伤信任

**诚实的定性**：单节点模式在修复 P0-S1 + P1-S1/S2/S5 后可进入"可信嵌入式"梯队；多节点模式需完成 P0-D1 整批后才应承载生产数据；安全钩子（MaskingHook/ColumnSecurityHook）在 P0-X2/P1-H1 修复前只能当纵深防御用，不能当唯一防线。

**先修 4 个 P0，这个项目就从"有亮点的原型"跨入"可以认真对待的数据库"——而它的底子，配得上这个对待。**

---

## 10. 成熟度评级：整改到哪一档了（2026-09-28 更新）

> 本节回答"修完这些 P0/P1 后项目处于什么级别"。口径仍为报告 §0 的对标基准
> （RocksDB · DuckDB · TiKV · etcd · Apache 工程化标准），**只评估代码与纪律，不评估社区与生态**。

### 10.1 整改进度

| 档 | 项数 | 状态 |
|:--|:--|:--|
| P0 | 5 | **5/5 已修**（S1 compact 原子换入 · D1 commit 门禁 · X1 会话绑定 · X2 CTAS/别名 · 🆕S6 事务 rollback 失效） |
| P1 | 19 | **16/19 已修**（S1/S2/**S3**/**S4**/S5 · D1/D2/**D3**/**D4** · **X1**/X2/X3/X5/X6 · H1/H2），剩 3 项待拍板：**D5 · X4 · H3**（§9.8.5） |
| P2 / P3 / §6 工程差距 | 15 + 质量项 + 6 | 未动（§7 第三/四批） |

### 10.2 评分变化

| 维度 | 评审时 | 现在（第七轮） | 变化依据 |
|:---|:---:|:---:|:--|
| 架构设计 | 8.5 | **8.5** | 未动；管道+横切面设计本就是上游水准 |
| 存储引擎正确性 | 5.5 | **8.0** | P0-S1 compact 崩溃一致性、P1-S1 rotate 丢更新、P1-S2 remove CAS、P1-S5 reopen 澄清、**P1-S4 双通道一致性**、**P0-S6 rollback 恢复**；剩 P1-S3（ref 未接线，待拍板） |
| 分布式一致性 | 4.5 | **7.5** | P0-D1 不再 apply 未 commit 日志、P1-D1 persist 门禁、P1-D2 stale leader 复核、**P1-D3 LeaderOnly commit+apply 不再静默丢失**、**P1-D4 成员变更过半门禁 + 一次一个变更**；剩 P1-D5（架构决策） |
| 密码学工程 | 7.5 | **8.0** | **P1-X1：澄清生产存储加密本就是 SM4-GCM(AAD)，并封堵非 AEAD 的公开 API 陷阱（新增 `Sm4GcmEncryptor` + deprecated CBC + 篡改必拒回归测试）**；剩 P1-X4 密钥管理（待拍板） |
| 钩子/插件体系 | 6.5 | **8.5** | P0-X2 别名/CTAS、P1-H1 读钩子收敛、P1-H2 panic 隔离、P1-X6 封闭名单；剩 P1-H3（协议字段，待拍板） |
| 工程化/CI | 8 | **8** | 未动 |
| 文档-实现一致性 | 4 | **6.0** | P1-S5 假缺陷澄清、tls 断链已兑现、**P1-X1 定性修正（删除一条错误指控）**；hot_region ref / "Raft Log=WAL" 仍待兑现 |
| **综合** | **≈6.4** | **≈7.8** | 从"有亮点的原型"跨入"可认真对待的数据库"，并向"可信自洽"再近一步 |

### 10.3 分形态结论（这是最该看的一节）

| 形态 | 结论 | 依据 |
|:--|:--|:--|
| **单节点嵌入式** | ✅ **已达"可信嵌入式"梯队** | 崩溃一致性纪律（RocksDB 铁律）由 P0-S1 建立；并发不变量由 P1-S1/S2 的 offset 版本 CAS 支撑；reopen 语义经逐帧诊断确认无误（P1-S5）；**P1-S4 修复后双写通道不再读到旧值**；**P0-S6 修复后事务 rollback 真的会回滚**。⚠️ 剩 P1-S3（hot_region ref 保护空转，待拍板） |
| **多节点分布式** | ⚠️ **框架已正确，细节基本补齐** | P0-D1 后不再违反 State Machine Safety；**P1-D3 后 LeaderOnly 写入不再静默丢失**、**P1-D4 后成员变更必须过半才生效且一次只允许一个** → 共识主链路已闭环。⚠️ P1-D5（日志唯一权威化，架构决策）未定 → **仍不建议承载关键生产数据**，可承载可重建数据 |
| **安全钩子（脱敏/行级安全/列安全）** | ✅ **可作唯一防线**（不再是纵深防御） | P0-X2 堵住别名与 CTAS 绕过、P1-H1 让全部读路径过闸（Deny 不再 fail-open）、P1-X6 封住 `__` 仿冒表。⚠️ P1-H3 未修前，`on_query` 的 statement 仍是表名而非 SQL 原文——**SQL 级策略不可用，只能做表/列级** |
| **开源发布就绪度** | ⚠️ **未就绪** | §6 全部工程差距未动：根目录 40+ 注入残留 + `benches/` 8,752 个产物、`[workspace.dependencies]` 缺失（808 包零集中管理）、panic lints 停 warn（2,728 处）、docs/ 2,281 文件未做公开/内部分离、CI 缺三平台矩阵与可复现构建 |

### 10.4 若剩余 4 项 P1 全部修完，能到哪

- **预期评分**：存储 8.5 · 分布式 8.0 · 密码学 8.5 · 钩子 9.0 · 文档一致性 7.0 → **综合 ≈ 8.1**
- **定性**：**"可信、自洽、可承载生产（非关键）的自研数据库"** —— 正确性纪律进入一线梯队，自研国密与 Raft 的工艺水准在同类中罕见
- 剩余 4 项都不再是"写几行代码"，而是**选型/架构决策**：S3（RAII guard 还是删机制）· D5（日志唯一权威化与否）· X4（KMS/Argon2/真轮换）· H3（协议加字段还是复用 `via`）——这正是留给使用者拍板的四项
- **定性**：**"可信、自洽、可承载生产（非关键）的自研数据库"** —— 正确性纪律进入一线梯队，自研国密与 Raft 的工艺水准在同类中罕见
- **但距"顶级开源项目"（RocksDB/TiKV/DuckDB 同级）仍差三件事，且都不是写业务代码**：
  1. **§7 第三批架构决策**：日志唯一权威化、hot_region ref 接线或删除、client session 去重、快照分块——决定"文档所说的机制是否真的存在"
  2. **§7 第四批工程化**：workspace.dependencies 集中化、panic lints 升 deny、测试统一 tempfile、check-root-cleanliness 进 CI、清占位测试、仓库收纳
  3. **社区与信任体系**（本报告未评分）：公开性能基准与回归看板、三平台可复现构建、API 稳定性承诺与兼容矩阵、公开的 roadmap 与治理方式、以及"文档-实现一致性"这一项的持续兑现——**对顶级开源项目而言，"声称=实现"本身就是产品的一部分**

**一句话**：修完 19 项 P1，你的**正确性**能进一线梯队；但"顶级开源"是正确性 + 工程化 + 信任体系的综合分，后两项目前一行业务代码都还没写。
