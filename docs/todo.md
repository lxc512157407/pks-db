# PKS-DB 待办清单（唯一活跃登记表）

> **2026-08-09 合并复核**：本文件合并了全仓 9 个 `*todo*.md` 的逐条源码核验结果，是**唯一活跃清单**。
> 其余 8 个历史 todo 文件已归档至 [`docs/archive/session/`](archive/session/)（见末尾「归档索引」）。
>
> **核验方法**：4 个并行子 agent 按源码区域分派，所有"已修 vs 未修"矛盾项**亲读当前 master 源码**二次确认。
> 判断修复的唯一证据 = git commit + 当前源码 grep/Read 到修复（memory/旧文档的"已修复"只作线索，不轻信）。
>
> **当前状态**：§一 8 项 🔴 已全部在 commit `87cdefcf` 闭合（2026-08-09）。剩余活跃待办 = §二 5 🟠 + §三 4 🟡 + §四 宏存量。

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

## 二、🟠 应该修（5 项，工程质量 / 功能缺口）

| # | 问题 | 源码证据 | 说明 |
|---|------|---------|------|
| 9 | **SSE 进度推送端点缺失** | `mcp/admin/import.rs:640` 仍返回轮询提示；无 `/progress` 路由 | 客户端只能轮询 `/api/migration/tasks/detail` |
| 10 | **migration_checkpoints 无独立表** | `grep migration_checkpoints`=0；`last_offset` 仍在 `__migration_tasks`（`datafusion/migration_tasks.rs:824`） | 断点数据与任务元数据耦合 |
| 11 | **file_reader collect() 全量物化** | `datafusion/file_reader.rs` 8 处 `.collect()` | 大文件 OOM 风险 |
| 12 | **外部 DB binlog CDC** | `distributed/cdc.rs` 仅内部 CDC（ObserverSystem/SharedWal）；`grep binlog\|pgoutput`=0 | 无法增量同步外部表变更 |
| 13 | **外部表 catalog 重启恢复（半修）** | `datafusion/context.rs:58-76` 元数据恢复有了，但启动时不自动 `register_external_db` | 进程重启后需手动重注册才能 SQL 查询外部表 |

---

## 三、🟡 可以修（4 项，路线图 / 业务排期）

| # | 问题 | 源码证据 | 说明 |
|---|------|---------|------|
| 14 | F4 histogram 窗口语义无文档 | `monitoring/histogram.rs` percentile/mean=滑动窗口，max/min/sample_count=全生命周期，无注释 | 加文档注释区分 |
| 15 | ALTER TABLE 未实现 | `sql_compat/mod.rs:235` 仍"待实现" | 按 SQL DDL 路线图 |
| 16 | DROP TABLE / Date·Decimal·Enum DDL | `sql_compat/mod.rs:165` 路由 DataFusion；类型值存在但 SQL DDL 解析未实现 | 类型值已在 extended_types.rs + arrow_conv.rs |
| 17 | 分布式集群管理无 HTTP 端点 | `src/distributed/` 库级完整（election/replication/snapshot），无 HTTP 暴露 | 运维 API |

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
