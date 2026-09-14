# PKS-DB 全仓代码审核报告（SOP 流程版） 2026-09-08 ZCode 主 agent + 5 并行探索代理 基线：工作树 @ 122a9d46

## 0. 范围与基线

- **审了什么**：全部 27 个 crates（1436 个 rs 文件）+ 根 src，五维度：架构合规、Rust 最佳实践/并发纪律、安全、数据正确性/可靠性、可维护性。深度 = 链路追踪 + 高危项行级读。
- **没审什么**：unsafe 存量（P4 已定级不动）、跨进程混沌注入点（P5）、内存模式边界（P6）——三者为旧报告（`code_review_report_20260906.md`）已定级项，本轮不重复统计。
- **基线**：commit `122a9d46`，但行号以 **2026-09-08 工作树**为准（同事有大量 WIP，引用前须重新锚定）。本轮为只读审核，未改任何源码。
- **核验方式**：5 个只读探索代理画图 + 初筛 → 全部 🔴/🟠 结论由主 agent 亲自读码/grep 复核（见附录反证表）；1 条代理断言被反证推翻（见 🟡-9）。

---

## 1. 保留勿动（经典组件）

旧报告四项经本轮复核维持正确，另补两项本轮验证过的刚修组件：

| 组件 | 位置 | 为什么是对的，不要动 |
|:---|:---|:---|
| TxnTableLock 锁中毒恢复 | `crates/pks-executor/src/table_lock.rs` | 有意设计（借用生命周期弃用 parking_lot），勿"好心迁移" |
| send_gate 串行化 | `crates/pks-storage/src/wal/group_commit.rs` | 四入口已收敛 allocate_and_enqueue，本轮复核无绕行 |
| crash_recovery C4 终态顺序 | `crates/pks-bitcask/src/bitcask_backend/crash_recovery.rs` | 只 finalize 全部 undo 成功的事务 |
| net_guard fail-closed 链 | `crates/pks-obs/src/net_guard.rs` | 文本层→parse 金标准→DNS 复检 |
| **replication_gate（P7）** | `crates/pks-distributed/src/replication/replicate.rs` | 必须从 index 分配前罩住 replicate_batch 全程，锁序=正确性（9/10→40/40 三轮实证）；并发调用方语义变为串行复制是刻意取舍 |
| **runtime/builder fail-fast（上线条件①）** | `crates/pks-distributed/src/runtime/builder.rs` | 多节点无 raft_dir 拒绝构建；`allow_in_memory_distributed` 仅测试放行 |

**认证/密码学面本轮核验通过（勿按"有问题"处理）**：API Key 常数时间比较（`http_security.rs:111` 等）、RBAC fail-closed（`pks-auth/src/rbac/authorizer.rs:166-212`，WIP 中的 `rbac/mod.rs` 现状只是再导出+DenyAll 占位）、SM4-GCM 随机 nonce+per-key 次数上限、SM2 hedged nonce、JWT 仅 RS256 白名单、口令 argon2id、SQL 深度双门（`sql-compat/parser.rs:37-49`）。

---

## 2. 必须修（🔴）

### 🔴-1 /dsqp 与 rmcp 全部 DSQP 写面被强制 super_admin——per-user RBAC 整体失效，处置注释声明与代码不符

- **现象**：`crates/pks-mcp/src/server/tools.rs:243-246`
  ```rust
  // S23.0 fail-closed 适配：call_dsqp 是本地直调入口（无网络面）……注入 super_admin 身份
  let resp = match crate::auth::principal_context::scope_with_auth_sync(
      Some(crate::auth::Principal::super_admin("mcp-local-direct")), None, || self.db.execute(&req))
  ```
- **根因**：`call_dsqp` 无条件把 task-local 身份覆盖为 super_admin（`principal_context.rs:115-131` 语义确认：`Some(p)` 即覆盖外层）。而它实际有三个**网络面**调用方：
  1. POST `/dsqp` 单条：`http_dsqp.rs:193`——入口在 :143-149 刚做完"转发身份还原"（P0 修复 扫描 #2，注释声称"让闸门按原始用户鉴权"），进 `call_dsqp` 即被覆盖击穿；
  2. POST `/dsqp` 批量：`http.rs:1711`；
  3. `/mcp` rmcp 工具面：`rmcp_engine.rs:203/222` 先 scope 真实身份，`call_dsqp` 内再覆盖。
- **验证门已过（反证尝试）**：① 三问全链——per-user Key 持有者过 `auth_pass_with_user_keys`（`http_security.rs:206`）→ `/dsqp` 不设 admin 门 → 内层覆盖 → executor 闸门读到 super_admin；② `grep call_dsqp` 全部网络调用点亲自核对；③ `scope_with_auth_sync` 语义亲自读码确认覆盖而非叠加。推翻失败。
- **影响面**：常规操作即触发——任何有效 per-user Key 在主写面（/dsqp、/mcp 工具）等价 super_admin，RBAC/RLS/归属闸门全部失效。**当前可达**。
- **修复方向**（低成本）：`call_dsqp` 移除无条件注入，改为"外层 task-local 已有身份则沿用，无身份才注入"（stdio 本地直调由调用方显式传 super_admin）；同时修注释使其与行为一致（类别 9 处置注释失实）。
- **工作量**：小（1 处 + 回归）。**副作用**：需确认无依赖"匿名直调提权"的内部路径（S23.0 fail-closed 下 anonymous DML 会被拒，恰好是引入此注入的动机——正确解法是让每个入口自己供身，而非入口内提权）。

---

## 3. 应该修（🟠）

### 🟠-1 CopyEngine 导入绕过 generation fence 与缓存失效（含 Overwrite 直穿 drop_table）

- `crates/pks-datafusion/src/copy_engine.rs`：写直穿 `storage.insert_many/insert_many_with_txn`（:577/:589/:610-612）；**全文件 grep 零命中** `invalidate/bump_generation/approx`；Overwrite 先 `storage.drop_table` 直穿（:686/:305），绕过 `PksDb::drop_table` 的失效链（`pks-engine/src/lib.rs:744-750`）；尾部 :789-825 只更新 foreign meta。
- 反证：Bug3 表锁已修（:666-672 注释），但 fence/失效确无（grep 实证）。影响：导入前后窗口 SELECT 结果缓存（60s TTL，`result_cache.rs:44`）与 approx 缓存服务导入前快照；fence 比对因 generation 未推进而放行旧缓存。
- 修复方向：`copy_with_progress` 成功路径（含 Overwrite 的 drop 分支）汇入 `dispatch_post::handle_write_side_effects` 同款失效（invalidate_table + bump_generation + approx）。

### 🟠-2 Restore 整库恢复后不失效任何缓存

- `crates/pks-executor/src/backup_ops.rs`：**全文件 grep 零命中** invalidate/bump/clear；`dispatch_post.rs:419-421` Restore 仅进审计名单。恢复=整库覆盖，恢复前缓存最长 60s 服务旧数据，plan cache/entity_graph 同险。
- 反证：symlink/大小上限两处安全修复在位（:245-259），失效缺失非误读。推翻失败。
- 修复方向：restore 成功后全库级失效（`invalidate_all` + 各表 generation 推进 + `clear_plan_cache`）。

### 🟠-3 分布式显式事务退化：txn_id 在存储层丢失，COMMIT 无 undo 保护

- `RemoteShardBackend` 未覆盖 `insert_with_txn/update_with_txn/delete_with_txn/replace_with_txn`（`storage_impl.rs` grep 零命中）→ 走 trait 默认（`pks-common/.../storage_trait.rs:85-91`，`_txn_id` 参数弃用）→ `leader_dml` 固定 `TxnId(0)`（`routing.rs:454-464`）。executor COMMIT 逐条 flush 携带的 `Some(txn_id)`（`transaction.rs:444-467`）到不了任何节点的 txn_journal → **分布式 COMMIT 中途崩溃无法回滚半提交**，与单机路径（undo 快照 + `recover_pending_txns`）行为分叉。
- 反证：机制三层亲自核对（覆盖缺失/默认实现弃参/固定 TxnId(0)）。同类分叉：`update_atomic` 的 `$inc` 跨节点转发退化为覆盖（`storage_impl.rs:290-316`，注释自认已知限制）。
- 修复方向：覆盖 4 个 txn 方法透传 txn_id（工作量大），或分布式下显式事务 fail-fast/文档化降级（成本低）。先拍板语义再动码。

### 🟠-4 WAL fsync 同步屏障结果被吞——durability 承诺 fail-open

- `crates/pks-storage/src/pax_backend/backend_helpers.rs:762`、`:847`（bulk_insert / bulk_insert_typed 两处）：
  ```rust
  // 同步屏障：确保 WAL 条目已落盘，防止崩溃丢失
  let _ = self.wal_sync();
  ```
  `wal_sync`（`pax_backend/mod.rs:483-498`）发 barrier entry 并阻塞等后台 flush，返回 `io::Result`。屏障失败后 Phase 2/3 照常注册内存并返回成功 → 崩溃时**已确认的写丢失**，且失败零日志。
- 反证：WAL 入队失败会 `return false` 回退（:758-759），唯独 fsync 屏障吞错——正是该屏障要防的场景。推翻失败。定级说明：异常路径 fail-open（可靠性-中）+ 静默丢已确认写的可能（高），按 SOP 取 🟠；启用该引擎 WAL 的部署全写路径可达。
- 修复方向：屏障失败上抛（fail-loud）或至少 `tracing::error!` + 健康降级标记。附注：此为引擎层 WAL，与 AGENTS.md"引擎层无 WAL"表述需对齐口径（嵌入式/单机形态路径）。

### 🟠-5 PITR/WAL 回放对内层 decode 失败静默跳过

- `crates/pks-storage/src/pax_backend/backend_impl.rs:780`：`if let Ok(pax) = PaxWalEntry::decode(&entry.data) { … }` 无 else——外层撕裂帧会 break（:763），但**解码成功、内层损坏**的条目被静默丢弃，恢复缺行且无日志无计数。
- 修复方向：else 分支 `tracing::error!`（含 LSN）+ 损坏计数，超阈值返回 Err。

### 🟠-6 Raft 快照边界读损坏被降级为 (0,0)——Follower 永远追不上

- `crates/pks-distributed/src/raft_log/store.rs:72`：`read_snapshot_meta(dir).unwrap_or((0, 0))`。`read_snapshot_meta`（:359-368）对**文件缺失**（新节点，合法）与**损坏/短读**（真异常）都返回 Err，此处混为一谈。代码自己的注释 :69-71 写明后果：边界丢失 → `term_for_index` 返回 None → prevLogTerm 校验失败 → Follower 永远追不上。
- 修复方向：区分 `ErrorKind::NotFound`（取 (0,0)）与其他错误（fail-loud 拒绝启动）。

### 🟠-7 协议入口 body 上限只铺了 /dsqp 与 /sql 两处

- `/api/*` admin 面 5 个文件各自带**无上限** `parse_body`（grep 实证：`admin/backup.rs:25`、`export.rs:26`、`migration.rs:23`、`import/upload.rs:13`、`storage.rs:24`，均为裸 `req.into_body().collect().await`）；`http.rs:55` 的 `MAX_BODY_SIZE` 是死常量（仅 :18 注释引用）。upload 的 100MB 检查在 collect **之后**（`upload.rs:89`）= 先吃满内存再拒绝。
- gRPC 复制端口更重：`grpc_transport/mod.rs:573` 无上限 `req.collect().await`，SM9 验签在 collect **之后**（:591）——能触达节点间端口的**未认证**攻击者可单流分块吃内存至 OOM。
- 反证：/dsqp（`http_dsqp.rs:27/58/82`）与 /sql（`http_sql.rs:18/33/59`）确已落实 32MB 预检+复检（探索代理原称"只有 /dsqp 落实"，反证收窄了范围——见附录）。
- 修复方向：统一 `Limited` body 封装（或 content-length 预检）替换 5 份 parse_body 拷贝；gRPC 侧加 max body cap 于 collect 之前。

### 🟠-8 pgwire 明文凭证且无 TLS

- `crates/pks-pgwire/src/serve.rs:73`：`process_socket(socket, None, handlers)`——TLS acceptor 硬编码 None（库参数位已留）；`handlers.rs:52-68` cleartext 口令=全局 API Key ≡ super_admin，过网即裸奔。缓解：默认仅绑 127.0.0.1（serve.rs:24）+ 无 Key fail-closed（:53-58）。
- 修复方向：配置化 TLS acceptor（参数位现成）；文档标注仅限本机/可信网络部署。同面加固：pgwire 登录者一律 super_admin scope（handlers.rs:187-189），per-user 无法走 wire 面——单 Key 泄露=HTTP+wire 双面全权，建议进路线图。

### 🟠-9 导入任务 fire-and-forget + 终态写入链不可见 → 僵尸 Running

- `crates/pks-mcp/src/admin/import/upload.rs:606-632`：`tokio::spawn` 后 JoinHandle 丢弃 + `let _ = result;`，无 panic 守护；失败兜底 `fail_task`（`migration_tasks.rs:1116-1126`）本身无终态拦截（对比 `update_task_status:1057-1062` 有）且写入再失败则无人知晓；scheduler 侧终态/水位写同样 `let _ =`（`migration_scheduler.rs:562/:580`——水位写失败=下个 tick 重复导入同一窗口）。
- 修复方向：spawn 闭包记录结果日志；`fail_task` 补终态判断；scheduler 两处 `let _ =` 改为 log+计失败。

---

## 4. 可以修（🟡）/ 暂不动（⚪）

| # | 级 | 问题 | 位置 | 要点 |
|:---|:---:|:---|:---|:---|
| 🟡-1 | 🟡 | 幂等缓存键无主体绑定 + 检查先于授权 | `dispatch.rs:148` vs `:191`；`idempotency_cache.rs:99` | 裸 key 命中即回放他人响应（需知 key）；key 掺 principal hash + 命中也过 authorize |
| 🟡-2 | 🟡 | COMMIT/ROLLBACK/OCC-abort 缺 approx 失效（🟠-1 修复不对称） | `transaction.rs:131/:208/:410` | 只有 result cache；grep `approx` 零命中；对照 `dispatch_post.rs:401-402` autocommit 路径有 |
| 🟡-3 | 🟡 | `__migration_schedules` 旧 key 行无迁移函数 → update 产生重复行/tick 双触发 | `migration_scheduler.rs:191-202/252-257/298-310` | tasks/versions/templates 均有 ensure 迁移，唯独 schedules 无；另 `__pks_intent_policy` 用 FNV-1a（`intent_gate/policy.rs:317-324`）与全库 SipHash 策略不一致，碰撞时 upsert 静默覆盖他表策略行 |
| 🟡-4 | 🟡 | fail_task 无终态拦截，可把 Completed 改写为 Failed | `migration_tasks.rs:1116-1126`；admin 入口 `admin/import/task.rs:427-437` | 迟到错误路径/手动 fail 篡改任务历史 |
| 🟡-5 | 🟡 | rollback_version 防重检查在锁外（TOCTOU 双回滚） | `migration_tasks.rs:355-375/402/447-475` | 策略2 执行 rollback_script 无表写锁；admin 低频 |
| 🟡-6 | 🟡 | handle_update_user 整行 RMW 丢更新（禁用可被并发授权回滚） | `admin/users.rs:198-257` | 无 version/CAS；admin 并发窗口 |
| 🟡-7 | 🟡 | 后台本地化去重标记非 panic 安全 → 表永久跳过本地化至重启 | `router.rs:261-269` | `finish_localizing` 在 await 之后非 Drop 语义；改 guard |
| 🟡-8 | 🟡 | count_placeholders 不处理 `''`/`\'` 转义 → 占位符计数偏差 | `pks-pgwire/src/handlers.rs:528` | 驱动端参数个数校验失败的可用性小 bug，非注入 |
| 🟡-9 | 🟡 | vector 同步路径 `block_in_place` 在 current_thread runtime 会 panic（潜在 API 地雷） | `pks-vector/.../svfusion/engine.rs:267-273` | **反证修正**：探索代理称 ffi.rs:109 用 current_thread——grep 全 crate 零命中，文件不存在，该触发前提被推翻；降为潜在地雷（仓内无 current_thread 构造），建议 doc 注明或 cfg 断言 |
| 🟡-10 | 🟡 | 错误原文回显客户端 + conn_str 带密码进日志 | `handlers.rs:113` 等；`context.rs:530` | 仓内已有 `mask_conn_str` 未用；XX000 收敛为通用消息+日志留底 |
| 🟡-11 | 🟡 | 架构合规：executor 三处历史遗留内联横切 | `dispatch_guard.rs:36-60/100-140`（RBAC/沙箱/SM 校验内联）；`dispatch_post.rs:448-476`（审计内联）；`:683-703`（CDC fan-out 绕过 CdcHook） | AGENTS.md 反模式（横切应走挂载点）；插件化收敛靶点，建议立专项 |
| 🟡-12 | 🟡 | pipeline_core 仍未接线；pks-gpu `PipelineCore/compute_pipelined` 悬空 | `pks-storage/src/pipeline_core/`（6 测试文件零生产调用）；`pks-gpu/src/gpu/pipeline.rs:48/:193` | 按 SOP 类别 1 五步决策树：pipeline_core 与生产 CryptoGuard/WAL 真实路径平行——立项接线或删除，二选一，勿继续双轨 |
| ⚪-1 | ⚪ | Leader 重定向拆除未回接 + `is_write_operation` 名单不全 | `http.rs:1749-1750`；`leader_redirect.rs:70-76` | 已有 `#[allow(dead_code)]`+注释；Follower 靠转发兜底 |
| ⚪-2 | ⚪ | ReconciliationHook 已上线但 AGENTS.md 插件清册未录（16→18） | `pks-distributed/src/reconciliation.rs:223` | 补文档即可 |
| ⚪-3 | ⚪ | Leader_dml 内联 trace 上下文 / 二进制格式错误 String 化（BlockPersistence trait） | `routing.rs:405-417`；`tiered_store/.../object_store.rs:133-215` | 可辩解为基础设施/低危，记录在案 |

### 本轮核验通过的正向结论（防止后人误报）

1. **历史"未接线"清单 5/6 已接线**（历史结论过时，更新）：filter_optimizer（`select.rs:854` 🟠-23 区域裁剪）、consistency→重生为 ReconciliationHook 插件（`runtime/builder.rs:280`）、monitoring（`state.rs:463` + admin API）、embedding_impl（`auto_embed.rs:26-85`）、region（`bitcask/engine/open.rs:21`）。
2. `quote_ident` 已收敛单定义（`pks-datafusion/src/lib.rs:118`；历史"4 处重复"不再成立）。
3. 生产 panic 面纪律良好：无生产 `lock().unwrap()`；protocol/pgwire 解码无 panic 面；批量执行有 catch_unwind + JoinError 类型化（`pks-engine/src/lib.rs:1127/1232-1238`）。
4. SQL 拼接历史结论维持：生产 `format!` SQL 标识符全经 `quote_ident`、pgwire 单语句限定、导出 limit 封顶。
5. std Mutex guard 跨 `.await`：多行扫描零命中。
6. 静态资源/导出响应头无路径遍历、S3 凭证已脱敏、登录限流+dummy PHC 抹平时序。

---

## 5. 系统性观察（上帝视角）

1. **"修复只铺一条路"是本轮最大模式**（6 实例）：`validate_import_path` 只铺 import/migration 面（foreign/register 与 sqlite 预览漏 → 🟠-7 关联面）；approx 失效只铺 autocommit（COMMIT 漏）；body 上限只铺 /dsqp /sql（/api 漏、gRPC 漏）；DF catalog 摘除只铺 SQL DROP（CopyEngine drop 漏）；旧 key 迁移只铺 tasks/versions/templates（schedules 漏）；终态拦截只铺 update_task_status（fail_task 漏）。**改善措施**：把"失效/白名单/上限/迁移/终态"五类横切不变式做成清单，按**入口枚举**对拍（CI grep 脚本：新增 `parse_body`/`storage.insert` 直穿点必须落在失效名单内），而非逐点补丁。
2. **处置注释与代码不符开始出现**（类别 9 复发信号）：`tools.rs:239-242`"本地直调无网络面"被三个网络调用方证伪；`http_dsqp.rs:134-142` P0 修复被内层覆盖击穿。**改善措施**：处置注释增加"覆盖范围"声明（"此修复覆盖 X 入口，不覆盖 Y"），复核时按范围对拍。
3. **缓存失效 4 种模式并存**（dispatch_post 统一路径 / COMMIT 手工路径 / CopyEngine 无路径 / 分布式 apply 端 hook）。**改善措施**：全部写出口收敛到 dispatch_post `handle_write_side_effects`（或做成 after_gate 插件），CopyEngine/Restore/事务 flush 汇入同一条管线。
4. **三个 SQL 入口身份语义互不一致**：/dsqp=强制 super_admin、/sql=全程 anonymous、pgwire=super_admin。**改善措施**：入口层统一"认证→供身"契约（scope 只在入口设一次，executor 只读不写），是 🔴-1 修复的架构级收口。
5. **单机 vs 分布式行为分叉清单**值得建：txn_id 丢失（🟠-3）、`$inc` 转发退化、leader redirect 拆除。分布式可用（旧报告结论）不因本轮动摇，但显式事务在分布式下的语义需产品拍板。

---

## 6. 优先级矩阵（ROI 排序）

| 优先 | 项 | 理由 | 依赖 |
|:---:|:---|:---|:---|
| P0 | 🔴-1 super_admin 覆盖击穿 | 安全-高-当前可达，修复成本一处 | 无；修后回归 /dsqp /mcp stdio 三面 |
| P1 | 🟠-4 WAL 屏障吞错 + 🟠-5 PITR 静默跳过 + 🟠-6 快照边界降级 | 三条都是"异常路径吞错"型持久性/可用性缺口，改动均为小刀（上抛/日志/区分 NotFound） | 无 |
| P1 | 🟠-7 body 上限统一封装 | 未认证 DoS 面（gRPC）+ 5 份拷贝收敛 | 无 |
| P2 | 🟠-1 CopyEngine 失效 + 🟠-2 Restore 失效 | 同根（失效管线缺口），与系统性观察 3 一并做 | 建议与失效收敛专项合并 |
| P2 | 🟠-9 导入任务僵尸 Running + 🟡-4 fail_task 终态 | 同一条状态机链一起修 | 无 |
| P3 | 🟠-3 分布式 txn 语义 | 需产品拍板后动码（覆盖 4 方法 vs fail-fast） | 拍板 |
| P3 | 🟠-8 pgwire TLS | 参数位现成，部署面决策 | 运维需求 |
| P4 | 🟡-1…🟡-10 | 按顺手程度清 | 无 |
| P4 | 🟡-11 内联横切收敛 + 🟡-12 pipeline_core 处置 | 架构专项，勿夹带 | 立项 |

---

## 附：反证尝试记录（🔴/🟠 强制）

| 结论 | file:line | 反证动作（具体） | 结果 |
|:---|:---|:---|:---|
| 🔴-1 | `tools.rs:243-246` | 亲读 `principal_context.rs:115-131` 确认 Some(p)=覆盖；grep `call_dsqp` 全调用点核对网络面（http.rs:1711/http_dsqp.rs:193/rmcp_engine）；亲读 http_dsqp.rs:143-149 确认外层身份先设后毁 | 推翻失败 → 保留 🔴 |
| 🟠-1 | `copy_engine.rs:577/589/610` | grep 全文件 invalidate/bump/approx → 零命中；亲读写入与尾部 meta 更新段 | 推翻失败 → 保留 |
| 🟠-2 | `backup_ops.rs` | grep 全文件 invalidate/bump/clear → 零命中；亲读 ：205-259 确认安全修复在位而失效缺失 | 推翻失败 → 保留 |
| 🟠-3 | `storage_impl.rs` | grep 4 个 `*_with_txn` 覆盖 → 零命中；亲读 trait 默认 `storage_trait.rs:85-91` 确认 `_txn_id` 弃参 | 推翻失败 → 保留 |
| 🟠-4 | `backend_helpers.rs:762/:847` | 亲读两处上下文；亲读 `wal_sync`（pax_backend/mod.rs:483-498）确认返回 io::Result 且入队失败路径会回退、唯独屏障吞错 | 推翻失败 → 保留 |
| 🟠-5 | `backend_impl.rs:780` | 亲读 ：758-792：外层 Err break 仅覆盖撕裂帧；内层 decode 无 else | 推翻失败 → 保留 |
| 🟠-6 | `store.rs:72` | 亲读 ：359-368：NotFound 与损坏同为 Err；:69-71 注释自证后果 | 推翻失败 → 保留 |
| 🟠-7 | `grpc_transport/mod.rs:573`；admin parse_body×5 | 亲读 gRPC collect 与验签顺序（:553-:639）；grep admin 5 文件 `async fn parse_body` 全裸 collect；反证代理"只有 /dsqp 落实"→ 发现 /sql 也落实（http_sql.rs:33/59），范围收窄为 /api/* + gRPC | 部分推翻（收窄）→ 保留 |
| 🟠-8 | `serve.rs:73` | grep 确认 None acceptor；亲读 handlers.rs:47-68 cleartext 源 | 推翻失败 → 保留 |
| 🟠-9 | `upload.rs:606-632` | 亲读 spawn 闭包与 `let _ = result`；亲读 fail_task 无终态拦截；grep scheduler :562/:580 `let _ =` | 推翻失败 → 保留 |
| （推翻） | `pks-vector/src/ffi.rs:109`（代理断言 current_thread） | grep 全 crate `new_current_thread\|new_multi_thread` → 零命中，文件不存在 | **推翻成功** → 🟠 降 🟡-9 |
| （修正） | `transaction.rs` approx 缺失（🟡-2） | 先怀疑已修（:131/:208/:410 有 invalidate_table）→ grep `approx` 全文件零命中，确认缺的恰是 approx_cache | 修正后保留 🟡 |

> 审核局限：与旧报告同——修复执行方与验收方历史上同为 agent 会话；本轮为主 agent 亲手复核全部 🔴/🟠，🟡 级未逐条二次反证（定级依据已含 grep/读码证据）。单人复核已按 SOP §1.1 换帽子证伪并留痕如上。
