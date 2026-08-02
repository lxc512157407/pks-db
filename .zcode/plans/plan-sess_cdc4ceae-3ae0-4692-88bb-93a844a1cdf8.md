## 异步执行地基方案（§5/§7/§8 的前置条件）

### 目标
给 CopyEngine 加进度钩子 + 把 import/execute 改为异步（spawn 后台执行，立即返回 task_id）。建成后 §5（任务感知执行+进度监控）、§8（断点续传）即可接线。

### 一、CopyEngine 进度回调 — 修改 copy_engine.rs

新增 `copy_with_progress()` 方法，在每批写入后回调上报累计行数：

```rust
pub async fn copy_with_progress(
    &self,
    external_table: &str,
    pks_table: &str,
    condition: &str,
    mode: WriteMode,
    on_progress: &dyn Fn(i64),  // 参数 = 累计已处理行数
) -> PksResult<CopyStats>
```

- 实现与现有 `copy()` 相同，唯一区别：在写入循环 line 177 `total_rows += ...` 之后加 `on_progress(total_rows);`
- 现有 `copy()` 改为委托：`self.copy_with_progress(..., &|_| {}).await`
- 现有 `copy_all()` / `copy_where()` 不变（走无回调的 `copy()`）

### 二、迁移执行器 — 新建 src/datafusion/migration_executor.rs

`MigrationExecutor` 持有 `Arc<PksDb>`（owned，可 move 进 spawn），封装"创建任务→执行→更新状态"全生命周期：

```rust
pub struct MigrationExecutor {
    db: Arc<PksDb>,
}

impl MigrationExecutor {
    pub fn new(db: Arc<PksDb>) -> Self { ... }

    /// 执行文件导入（在 tokio::spawn 中调用）。
    /// 全流程：Running → CopyEngine（带进度回调）→ Completed/Failed
    pub async fn execute_import(
        &self,
        task_id: &str,
        file_path: &str,
        format: &str,
        target_table: &str,
        write_mode: WriteMode,
    ) -> PksResult<CopyStats> {
        // 1. update_task_status → Running
        // 2. PksSessionContext::new(&self.db) + CopyEngine::new
        // 3. register_external_file（临时表）
        // 4. copy_with_progress，闭包捕获 Arc<PksDb> + task_id，每批调 update_task_progress
        // 5. 注销临时表
        // 6. 成功 → update_task_status(Completed)；失败 → fail_task
    }
}
```

**关键**：闭包 `move |rows| { update_task_progress(&db_clone, &task_id, rows, 0, rows) }` 捕获 `Arc<PksDb>` 副本——因为 `Arc` clone 廉价且 Send。

**参考已有模式**：`router.rs:191` 的 `tokio::spawn(async move { PksSessionContext::new(&db); CopyEngine::new(&db, &ctx); ... })` 已证明此模式编译通过、运行正常。

### 三、异步导入端点 — 修改 src/mcp/admin/migration.rs

新增 `POST /api/migration/execute`（与现有同步 `/api/import/execute` 并存，向后兼容）：

```rust
pub async fn handle_migration_execute<B>(req, server) -> BoxRes {
    // 1. 解析 body（file_path, format, target_table, write_mode）
    // 2. 创建 MigrationTask（Pending 状态）
    // 3. tokio::spawn(executor.execute_import(...))
    // 4. 立即返回 { task_id, status: "pending" }
}
```

注册路由到 http.rs：`(POST, "/api/migration/execute") => handle_migration_execute`

### 四、模块注册

- `src/datafusion/mod.rs`：`pub mod migration_executor;` + `pub use migration_executor::MigrationExecutor;`
- `src/mcp/http.rs`：注册 `/api/migration/execute` 路由

### 涉及文件

| 操作 | 文件 | 内容 |
|------|------|------|
| 修改 | `src/datafusion/copy_engine.rs` | 新增 `copy_with_progress()`，`copy()` 委托 |
| 新建 | `src/datafusion/migration_executor.rs` | MigrationExecutor + execute_import |
| 修改 | `src/datafusion/mod.rs` | 注册 migration_executor |
| 修改 | `src/mcp/admin/migration.rs` | 新增 handle_migration_execute |
| 修改 | `src/mcp/http.rs` | 注册 /api/migration/execute 路由 |

### 不改的（保持向后兼容）
- ❌ 不改现有 `/api/import/execute`（同步，保留给不需要任务追踪的场景）
- ❌ 不改 CopyEngine 已有方法签名（只新增 copy_with_progress）

### 验收标准
1. `cargo build --features datafusion-integration` 编译通过
2. `POST /api/migration/execute` 立即返回 task_id，不阻塞
3. 任务执行期间 `GET /api/migration/tasks/detail?task_id=xxx` 可查到进度更新（Running → Completed）
4. CopyEngine 现有测试仍通过
