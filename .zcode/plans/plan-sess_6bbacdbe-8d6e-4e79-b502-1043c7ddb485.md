# SQL 跨请求事务支持（txn_id 注册表方案）

## 目标
让 `BEGIN; <复杂查询>; COMMIT;` 能跨 HTTP 请求工作，消除"当成传统数据库用时事务走不通"的死穴。**复用 DSQP 的 `transaction_id`**，DSQP 和 SQL 事务是同一套机制。

## 设计核心
在 `PksDb`（或 DsqpExecutor）加一个 **`txn_id → SessionContext` 注册表**，与现有 `txn_start_times`（`state.rs:95`）、`txn_write_guards`（`:168`）同构：
- **BEGIN**：服务端生成 txn_id（复用 `next_txn_id()`）→ 建 PksSessionContext → 存入注册表 → 返回 txn_id
- **后续 SQL**：请求带 txn_id → 从注册表取对应 context 执行（不 new 新的）
- **COMMIT/ROLLBACK**：用取出的 context 执行 → 从注册表注销 + 释放 held locks（复用 `release_all_for_txn`）

## 改动点（6 处，全部照搬现有模式）

### 1. `src/sql_compat/mod.rs` — SqlRequest 加字段
```rust
pub struct SqlRequest {
    pub sql: String,
    #[serde(default)]
    pub transaction_id: Option<String>,  // 新增：None=自动提交，Some=继续事务
}
```

### 2. `src/datafusion/context.rs` 或新文件 — TxnSessionRegistry
```rust
pub struct TxnSessionRegistry {
    // txn_id → 该事务专属的 PksSessionContext
    contexts: RwLock<HashMap<String, Arc<PksSessionContext>>>,
}
impl TxnSessionRegistry {
    pub fn begin(&self, db: &Arc<PksDb>) -> PksResult<(String, Arc<PksSessionContext>)>;
    pub fn get(&self, txn_id: &str) -> Option<Arc<PksSessionContext>>;
    pub fn end(&self, txn_id: &str);  // 注销
}
```
复用 `next_txn_id()` 生成 id；context 用 `Arc` 共享（多请求并发读同一事务 context 时，DataFusion SessionContext 是 Send+Sync）。

### 3. `src/datafusion/router.rs` — PksSqlRouter 支持复用 context
新增方法（不改现有 `new`）：
```rust
pub fn with_context(db: Arc<PksDb>, ctx: Arc<PksSessionContext>) -> Self;
```
现有 `new()` 保持不变（自动提交路径仍每请求 new）。

### 4. `src/sql_compat/mod.rs` — execute_statement 加 Transaction 分支
在 `:247 _ =>` 之前加：
```rust
Statement::StartTransaction { .. } => // 调 registry.begin()，返回 txn_id
Statement::Commit { .. } => // 取 ctx，调 DataFusion COMMIT，registry.end()
Statement::Rollback { .. } => // 取 ctx，调 DataFusion ROLLBACK，registry.end()
```
**关键**：BEGIN/COMMIT/ROLLBACK 这三条**不走 router.execute_rows**（那是查询路径），而是直接操作注册表。

### 5. `src/sql_compat/handler.rs` — handle_sql_post 按 txn_id 路由
```rust
pub async fn handle_sql_post(sql_request: SqlRequest, db: &Arc<PksDb>) -> SqlResponse {
    match &sql_request.transaction_id {
        None => { /* 现有逻辑：每请求 new router */ }
        Some(txn_id) => {
            // 从 registry 取 ctx，用 with_context 建 router 执行
        }
    }
}
```

### 6. `src/mcp/http_sql.rs` — 无需改
HTTP 入口已经把 `SqlRequest` 整体反序列化（`:67 simd_json::from_slice::<SqlRequest>`），加了字段自动支持。客户端在事务中间请求带 `{"sql": "...", "transaction_id": "txn_batch_42"}` 即可。

## 关键设计决策

1. **为什么用 Arc<PksSessionContext> 而不是 &**：context 要跨请求存活，必须 owned；Arc 让多请求共享同一事务的 context。
2. **为什么不直接存 DataFusion SessionContext**：PksSessionContext 是项目自己的包装（含 register_all、foreign_tables 恢复），存它更完整。
3. **并发安全**：DataFusion SessionContext 内部有锁（Send+Sync），同一事务的 context 被多个并发请求读是安全的。但**同一事务串行执行更合理**（事务本来就是顺序语义），文档建议客户端不要并发同一 txn_id。
4. **不碰 DSQP transact**：DSQP 的 `execute_batch_transaction`（单请求内多操作原子）继续工作，不动。本方案只补"SQL 跨请求"这条缺失路径。
5. **超时清理**：注册表项要有 TTL 或在 BEGIN 时记 `txn_start_times`，避免客户端崩溃不 COMMIT 导致 context 永驻（复用 `txn_start_times` 已有字段）。

## 不做的事
- 不改 DSQP transaction_id 机制（它是基础，只复用）
- 不改 executor 层 2PL/generation fence（那是并发控制，与 context 生命周期正交）
- 不处理分布式跨分片事务（那走 2PC，独立路径）
- 不自动 GC 死事务的 context（首版用 TTL/显式 COMMIT 即可，GC 是后续优化）

## 风险与验证
- **风险**：DataFusion SessionContext 长期持有，期间若外部表 schema 变化，context 里的 provider 可能过期。缓解：BEGIN 时新建 context（不从池里取旧的），事务期间外部表 schema 一般不变。
- **验证**：写集成测试 `BEGIN → SELECT(JOIN) → INSERT → COMMIT` 跨 4 个 HTTP 请求，验证事务内可见性 + 提交后持久化。本机需临时改 .cargo/config.toml linker（VS18 Insiders）跑 cargo test，验证后还原。
- **回滚纪律**：若 cargo check/test 失败，只还原我自己改的文件。

## 影响范围
改 5 个文件（mod.rs/router.rs/handler.rs + 新 registry 文件），加 ~150 行。不破坏现有任何路径（自动提交 SqlRequest 不带 transaction_id 字段，走原逻辑）。