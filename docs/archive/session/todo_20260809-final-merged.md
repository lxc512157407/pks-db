# PKS-DB 待办清单（已归档 — 2026-08-09 全部处置完毕）

> 📄 **本文件已于 2026-08-09 归档**（移至 `docs/archive/session/todo_20260809-final-merged.md`），不再活跃。
> 全部 17 项（§一 8 🔴 + §二 5 🟠 + §三 4 🟡）均已处置：已修 / 降级（做了有害或库限制）/ 明确不实现（ALTER/binlog，理由见 `roadmap.md §不纳入核心的功能及理由`）。
> **剩余活跃代码待办：无。** 后续有新待办请新建 `docs/todo.md`，不要在本归档文件上追加。

> **2026-08-09 合并复核**：本文件合并了全仓 9 个 `*todo*.md` 的逐条源码核验结果，是**唯一活跃清单**。
> 其余 8 个历史 todo 文件已归档至 [`docs/archive/session/`](archive/session/)（见末尾「归档索引」）。
>
> **核验方法**：4 个并行子 agent 按源码区域分派，所有"已修 vs 未修"矛盾项**亲读当前 master 源码**二次确认。
> 判断修复的唯一证据 = git commit + 当前源码 grep/Read 到修复（memory/旧文档的"已修复"只作线索，不轻信）。
>
> **当前状态**：
> - §一 8 项 🔴 全部在 commit `87cdefcf` 闭合（2026-08-09）。
> - §二 5 🟠：#9 SSE + #13 外部表恢复 已修；#10/#11 降级（拆表有害/库限制）；#12 binlog **明确不实现**（产品定位冲突）。
> - §三 4 🟡：#14 文档 + #15 ALTER **明确不实现**（SQL 二等公民）+ #16 DROP+类型 DDL 全修 + #17 移除（已闭合）。
> - **剩余活跃代码待办：无。** ALTER TABLE / binlog CDC 经评估**明确不实现**（理由见 §二#12、§三#15 + `architecture.md` §SQL 兼容层定位 + `roadmap.md`），不再作为待办反复提出。

---

## 一、🔴 必须修（8 项）— ✅ 全部已修 (commit `87cdefcf`, 2026-08-09)

> **状态**：8 项全部在 commit `87cdefcf` 落地，逐项源码核验真实存在（非虚假修复）。下表保留原始证据列作为审计追溯。

| # | 问题 | 原始证据（修复前亲读确认） | 实际修法 |
|---|------|---------------------|------|
| 1 | **E2 upsert 自动提交自死锁**（5s 超时→Deadlock） | `executor/insert.rs:204-207` 取表写锁后调 `execute_insert` 重入；注释"重入会自跳过"只覆盖显式事务 Some 不覆盖 None；`grep execute_insert_locked`=0 | ✅ 拆 `execute_insert` 为持锁入口 + `execute_insert_locked`（假定已持锁），upsert insert 分支改调后者 |
| 2 | **E3 graph 成功响应误填 `error: Some`**（4 操作永远被误判失败） | `executor/graph_query.rs:87/172/273/358` 成功路径 `status:"success"` 但 `error: Some(...)` | ✅ 4 处成功路径 `error` 改 `None`；同时删除误引入的 `format_results` + 死绑定 |
| 3 | **E4 SSE 对所有认证用户恒 401** | `mcp/http_sse.rs:29` 用空 `SessionManager::new()` 校验，与 `http.rs:122` 共享实例隔离；`has()` 恒 false | ✅ `build_sse_response` 增 `sessions: &SessionManager` 参数，2 调用方（`http_mcp.rs`/`http_dsqp.rs`）+ 4 测试文件 24 调用方传入共享引用 |
| 4 | **F1 Prometheus TYPE/quantile 非法**（histogram_quantile 无法消费） | `monitoring/metrics.rs:381` `# TYPE ... histogram` + `:396` `{percentile="P{}"}`（既非合法 histogram 也非 summary） | ✅ TYPE 改 `summary`，标签 `percentile="P{}"`→`quantile="{}"`（小数） |
| 5 | **F2 logger JSON 注入**（`"`/`\`/控制字符破坏 JSON 行） | `monitoring/logger.rs:48/52` 裸 `format!` 拼 message/key/value，无转义；`grep escape_json_string`=0 | ✅ 改用 `serde_json::Value::Object` 内建 RFC 8259 转义（非手写轮子），删 `escape_json_string`；加 `LogLevel::as_str()` |
| 6 | **F3 logger 耦合功能标志**（`enable_logging=true`+功能标志=false 时日志静默丢） | `monitoring/metrics.rs:271-300` logger 调用嵌在 `enable_performance`/`enable_cache` 块内 | ✅ logger 调用提到功能标志块外，仅取决于 logger 是否存在 |
| 7 | **18-🔴-1 flush 非原子写**（崩溃留 0 字节/torn 文件） | `storage/pax_backend/utils/pax_io.rs:106` + `pax_incremental/incremental_checkpoint.rs:144` 仍 `File::create`（只加了 fsync，没做 temp+rename） | ✅ 复用 `io_util::pks_atomic_write_stream`（tmp→fsync→rename→sync 父目录）；删自造 `make_tmp_path` 轮子 |
| 8 | **register_entity 无 schema 变更锁**（并发建表 TOCTOU） | `entity/registry.rs:20-30` 仅靠 DashMap 原子性，无 schema mutation lock；`grep SchemaMutationLock`=0 | ✅ `PksDb.schema_lock: Arc<Mutex<()>>` 持有于 create_table/drop_table/clear_all_schemas；restore/audit 单线程自洽（已注释说明） |

> ⚠️ **重要教训（历史留痕）**：#1-#6 曾在 `docs/20260807-todo.md` §10/§12 + agent memory 中标"已修复"，
> 但 2026-08-09 逐行亲读当前 master 确认**源码中根本不存在**（git log 2026-08-06~08-08 也无对应 commit）。
> 这些是工作区临时改动，未 commit 即被刷新丢失。详见 memory `uncommitted-fixes-lost-on-refresh-20260809`。
> 唯一真在源码中的同区域修复 = E1（`src/lock_util.rs:24-44` poison recovery，commit `e81c3616`）。
> **本次（87cdefcf）已真正 commit 落地，不再有"工作区丢失"风险。**

---

## 二、🟠 应该修（5 项）— 状态更新（2026-08-09 第二轮）

| # | 问题 | 状态 | 说明 |
|---|------|------|------|
| 9 | **SSE 进度推送端点缺失** | ✅ **已修** | 新增 `GET /api/migration/tasks/progress?task_id=` SSE 流式端点（`import.rs` `handle_task_progress_sse`）；表轮询驱动，复用 `get_task`+`format_sse_event`；http.rs 闭包旁路分流 BoxBody |
| 10 | **migration_checkpoints 无独立表** | ⬇️ **降级：可接受设计（拆表有害）** | 调研发现 `last_offset` 与 `status` 在同一 `task_lock` 下整行 RMW 是**有意的并发保护**（`:38-39` 注释记录历史 bug）；读点仅 1 处、写函数仅 1 个；拆表会破坏原子性，收益为零 |
| 11 | **file_reader collect() 全量物化** | ⬇️ **降级：已知库限制** | calamine 0.26 的 `Range<Data>` 全量入内存，无流式 API；6 处 collect 是 Arrow 列存构造+类型推断固有需求；已加 50MB 阈值保护（`preview_file` Excel 分支）拒绝超大文件预览 |
| 12 | ~~**外部 DB binlog CDC**~~ | ❌ **明确不实现（产品定位冲突）** | PKS-DB 定位是 **AI Agent 主存储**（不是外部 DB 的从库/缓存）。binlog CDC（把 MySQL/PG 变更同步进来）与"主存储"定位冲突——若需同步外部数据源应走**导入/本地化**路径（`swap_to_local`），而非实时 binlog 复制。内核 CDC 能力（`distributed/cdc.rs` 的 `ObserverSystem`/`CdcStream`）面向**集群内部变更广播**（PksHook `after_wal` 钩子捕获），已满足产品需求。不实现理由已写入 `architecture.md` + `roadmap.md`，**不再作为待办反复提出**。 |
| 13 | **外部表 catalog 重启恢复（半修）** | ✅ **已修** | 新增 `PksSessionContext::register_foreign_all()`，`sql()`/`sql_dataframe()` 调用前自动重注册未本地化外部表进 catalog；幂等（`table_exist` 守卫）+容错（单个失败不阻断）；feature 门控：DB 类依赖 datafusion-integration |

---

## 三、🟡 可以修（4 项）— 状态更新（2026-08-09 第二轮）

| # | 问题 | 状态 | 说明 |
|---|------|------|------|
| 14 | F4 histogram 窗口语义无文档 | ✅ **已修** | `monitoring/histogram.rs` 加完整窗口语义文档（struct 注释表+各方法标窗口边界） |
| 15 | ~~ALTER TABLE 未实现~~ | ❌ **明确不实现（SQL 二等公民）** | PKS-DB 中 SQL 是**二等公民**（`roadmap.md`：SQL 仅做可选适配器）。PAX 列存无"加列=轻量新文件"路径（列在 block 内紧凑排列），ALTER 列变更是引擎级工程。改表需求走**建表→导入→删旧表**或 DSQP/HTTP schema API。`sql_compat`+`router.rs` ALTER 已诚实报错（消除静默假成功）。不实现理由已写入 `architecture.md` + `roadmap.md`，**不再作为待办反复提出**。 |
| 16 | DROP TABLE / Date·Decimal·Enum 类型 DDL | ✅ **全修** | `router.rs` + `sql_compat/mod.rs` DROP TABLE 拦截接通 `PksDb::drop_table`（内核完整实现：schema_lock+存储删除+entity/relation 清理+持久化）；`IF EXISTS` 支持。**类型 DDL 已修**：新增 `translator::sql_data_type_to_field_type()`（sqlparser `DataType`→`FieldType`，复用 Plan 1 字段映射规则），`CREATE TABLE` 双路径（`sql_compat/mod.rs` + `datafusion/router.rs`）接通 `PksDb::create_table`，支持 Date/Decimal/Enum/Timestamp/Uuid 等全部存储层已实现类型 |
| 17 | 分布式集群管理无 HTTP 端点 | ✅ **已闭合（移除）** | `mcp/admin/cluster.rs` + `http.rs:673-710` 已注册 6 条路由（cluster/nodes/scale/drain/backup/restore），覆盖集群管理语义。原登记过时 |

---

## 四、todo!/unimplemented! 宏存量（CI 阻断维度）

> 与上文"语义待办"不同维度：本节是 `scripts/check-unimplemented.sh` 机械扫描的宏/注释标记。
> 维护原则：白名单只减不增；新增 `todo!`/`unimplemented!`/`TODO:`/`FIXME:` 会阻断 PR。

| 类型 | 数量 | 说明 |
|------|------|------|
| `unreachable!`（数学不变量 + match 穷尽） | 13 | 合法防御，永久保留 |
| `unimplemented!` | 0 | 已清零 |
| `TODO`/`FIXME` 注释（路线图/设计提醒） | 6 | 非阻塞 |

**6 处 TODO 注释**：`auth/sm9_auth.rs:156`（P0 部署）/ `auth/sm9_node.rs:113`（P3 nonce）/ `distributed/cdc.rs:471`（引用）/ `executor/dispatch.rs:136`（历史说明）/ `mcp/admin/backup.rs:70`（对象存储路线图）/ `mcp/http_dsqp.rs:168`（SSE pub-sub P2）。
白名单见 `scripts/.unimplemented-ignore`（CI 实际读取）。

---

## 五、✅ 已随进度真解决（摘要，源码核验通过）

> 详见各归档文件。判断均以 git commit + 当前源码 grep 为准。

- **16 项 S-3 instance-ize**（全局静态→实例字段）：全部完成（result_cache / gc_worker / audit_log / dispatch_guard / materialized_view / plan_cache / filter_plan 等）
- **4 项功能补全 TODO**：sm9/g2.rs `hash_to_g2` 删除 / search.rs feedback_query / router_core.rs tombstone_log / region/helpers.rs V2 zone map
- **18-🟠-3** Str→parse 静默变 0 → `types.rs:259/284` 改 `.parse().ok()` 返 None
- **18-🟠-5** decompress 基数无界 → `pax_io_column.rs:61/92/117` + `pax_compress/compress.rs:61` + `value_compress.rs:85` 全加上限（256MB/64MB/1M）
- **#3** CopyEngine 绕过表锁 → `copy_engine.rs:678` `acquire_write_lock`
- **#18** KG 双图漂移 → `graph_rag/engine.rs:60` `kg` 改 `Arc<RwLock>` + `shared_arc()`
- **#10 Monaco** / **#11 GraphBrowser** → `QueryEditor.tsx`/`GraphBrowser.tsx` 已接入
- **DataFusion 54 API** → `cargo check --lib` + `cargo test --lib --no-run` 均 0 error
- **SM3 哈希链**（P0-3）→ `audit_log.rs:90` prev_hash + `:294-325` flush_batch 链式 + `:482-520` verify 真迭代（替代了 bae51f79 虚假修复）
- **E1** poison 死锁 → `lock_util.rs:24-44`（commit `e81c3616`，第七轮唯一真落地的 executor 修复）
- 124 项历史 bug + 32 项 🔴 审计修复：多数已修（详见归档）

---

## 六、归档索引（历史 todo 文件，已合并至本文件后归档）

| 原路径 | 归档位置 | 性质 |
|--------|---------|------|
| `docs/20260804-todo.md` | `docs/archive/session/docs_20260804-todo.md` | 10/11/12 报告审计修复跟踪（register_entity 锁提取至 §一#8） |
| `docs/20260807-todo.md` | `docs/archive/session/docs_20260807-todo.md` | executor/monitoring 7 项 🔴 提取至 §一#1-#6（**注：原文 §10/§12 标"已修复"为误，源码未落地**） |
| `src/doc/20260805-todo.md` | `docs/archive/session/src_20260805-todo.md` | 14 项审计复核（#1/#2/#6/#8 提取至 §二） |
| `src/docs/20260807-todo.md` | `docs/archive/session/src_20260807-todo.md` | `docs/20260807-todo.md` 的重复副本 |
| `plans/20260802-todo.md` | `docs/archive/session/plans_20260802-todo.md` | 124 bug 登记全清；功能缺口（ALTER/DROP/DDL）提取至 §三#15-#16 |

> 早先已在归档区的 `docs/archive/session/20260804-todo.md`（32 项 🔴）、`20260805-todo.md`（37 项）、`plans/archive/20260730-todo.md` 保持原位（历史快照，与新归档同名但内容不同）。
