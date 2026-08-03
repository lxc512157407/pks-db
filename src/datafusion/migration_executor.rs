//! 迁移执行器（Plan3 §5 异步执行地基）—— 绑定 MigrationTask 的异步导入执行。
//!
//! ## 设计
//!
//! `MigrationExecutor` 持有 `Arc<PksDb>`（owned，可 move 进 `tokio::spawn`），
//! 封装"任务状态机驱动 + CopyEngine 带进度回调执行"全生命周期：
//!
//! ```text
//! handle_migration_execute
//!     │
//!     ├─ 创建 MigrationTask (Pending)
//!     │
//!     └─ tokio::spawn ──────────────────────────────┐ (立即返回 task_id)
//!                                                   ▼
//!         execute_import(task_id, file, target):
//!             1. update_task_status → Running
//!             2. CopyEngine.copy_with_progress(on_progress)
//!                  │  每批写入后回调 ──→ update_task_progress(rows)
//!             3. 成功 → update_task_status(Completed)
//!                失败 → fail_task(error)
//! ```
//!
//! ## 进度回调
//!
//! `on_progress` 闭包捕获 `Arc<PksDb>` 副本（廉价 clone + Send），
//! 每批写入后调用 `update_task_progress` 持久化累计行数到 `__migration_tasks`。
//! 调方（`GET /api/migration/tasks/detail`）可实时读取进度。

use crate::datafusion::{
    create_version, fail_task, get_task, update_task_progress, update_task_status, CopyEngine,
    CopyStats, MigrationVersion, PksSessionContext, TaskStatus, WriteMode,
};
use crate::engine::PksDb;
use crate::error::PksResult;
use chrono::Utc;
use std::sync::Arc;

/// 对 SQL 标识符做标准双引号转义（DataFusion 标准 SQL 方言）。
/// 规则：内嵌双引号加倍 `"` → `""`，整体用 `"..."` 包裹。
fn quote_ident(ident: &str) -> String {
    if ident.starts_with('"') && ident.ends_with('"') {
        // 已引用过，只需转义内嵌引号
        ident.replace('"', "\"\"")
    } else if ident.contains('"') || ident.contains(' ') || ident.contains('.') {
        format!("\"{}\"", ident.replace('"', "\"\""))
    } else {
        ident.into()
    }
}

/// 迁移执行器——在后台异步执行导入任务并追踪进度。
///
/// 持有 `Arc<PksDb>`（owned），可整体 move 进 `tokio::spawn`。
/// 设计参考 `router.rs:191` 已验证的 spawn 模式。
pub struct MigrationExecutor {
    db: Arc<PksDb>,
}

impl MigrationExecutor {
    /// 创建执行器。
    pub fn new(db: Arc<PksDb>) -> Self {
        Self { db }
    }

    /// 执行文件导入（应在 `tokio::spawn` 中调用）。
    ///
    /// 全生命周期：
    /// 1. 任务状态置为 Running
    /// 2. 注册源文件为 DataFusion 外部表（临时名 `__migration_source`）
    /// 3. CopyEngine 带进度回调执行复制（每批更新 task 进度）
    /// 4. 注销临时表
    /// 5. 成功 → Completed；失败 → fail_task(error) 并返回 Err
    ///
    /// # 参数
    /// - `task_id`: 已创建的 MigrationTask ID（handler 先 create_task 再调本方法）
    /// - `file_path`: 源文件路径
    /// - `format`: 文件格式（csv/parquet/json/xlsx）
    /// - `target_table`: 目标 PKS 表名
    /// - `write_mode`: 写入模式
    pub async fn execute_import(
        &self,
        task_id: &str,
        file_path: &str,
        format: &str,
        target_table: &str,
        write_mode: WriteMode,
    ) -> PksResult<CopyStats> {
        // 1. 标记 Running
        if let Err(e) = update_task_status(&self.db, task_id, TaskStatus::Running) {
            tracing::warn!(error = %e, task_id, "更新任务状态为 Running 失败（继续执行）");
        }

        // 2. 读取断点续传起点（若任务之前被暂停过，last_offset > 0）
        let start_offset = crate::datafusion::migration_tasks::get_task(&self.db, task_id)
            .ok()
            .flatten()
            .map(|t| t.last_offset)
            .unwrap_or(0);

        // 3. 构建 session + CopyEngine
        let ctx = PksSessionContext::new(&self.db);
        let copy_engine = CopyEngine::new(&self.db, &ctx);

        // 4. 注册源文件为临时外部表
        let temp_name = "__migration_source";
        if let Err(e) = ctx.register_external_file(temp_name, file_path, format).await {
            let msg = format!("register_external_file 失败: {e}");
            let _ = fail_task(&self.db, task_id, &msg);
            return Err(crate::error::PksError::StorageError(msg));
        }

        // 4b. 探测源数据总行数（轻量 COUNT(*)），填入 task.total_rows 让进度条有效
        //     断点续传场景下不重算（total_rows 已在首次运行时设好）
        if start_offset == 0 {
            let total_rows = match count_source_rows(&ctx, temp_name).await {
                Ok(n) => n,
                Err(e) => {
                    tracing::warn!(error = %e, task_id, "探测源行数失败，进度条将显示相对进度");
                    0
                }
            };
            if total_rows > 0 {
                if let Err(e) = crate::datafusion::migration_tasks::set_task_total_rows(
                    &self.db,
                    task_id,
                    total_rows,
                ) {
                    tracing::warn!(error = %e, task_id, "写入 total_rows 失败（不影响复制）");
                }
            }
        }

        // 5. 可取消 + 断点续传复制
        //    进度回调：每批写入后持久化 rows_processed + last_offset
        //    取消回调：每批写入前检查任务状态（Paused/Cancelled → 中止）
        let db_for_progress = Arc::clone(&self.db);
        let task_id_owned = task_id.to_string();
        let db_for_cancel = Arc::clone(&self.db);
        let task_id_cancel = task_id.to_string();
        let result = copy_engine
            .copy_cancellable(
                temp_name,
                target_table,
                "1=1",
                write_mode,
                start_offset,
                &move |rows_processed: i64| {
                    // 持久化进度（全局累计 = start_offset + 本次写入）
                    if let Err(e) = update_task_progress(
                        &db_for_progress,
                        &task_id_owned,
                        rows_processed,
                        0,
                        rows_processed, // last_offset = 全局累计行数
                    ) {
                        tracing::warn!(error = %e, "更新任务进度失败（不影响复制）");
                    }
                },
                &move || {
                    // 检查任务是否被用户暂停/取消
                    match crate::datafusion::migration_tasks::get_task(&db_for_cancel, &task_id_cancel) {
                        Ok(Some(task)) => {
                            matches!(
                                task.status,
                                TaskStatus::Paused | TaskStatus::Cancelled
                            )
                        }
                        _ => false,
                    }
                },
            )
            .await;

        // 6. 注销临时表（无论成功失败）
        let _ = ctx.session_context().deregister_table(temp_name);

        // 7. 更新任务终态
        match result {
            Ok(stats) => {
                // 检查是否被取消（而非自然完成）
                let was_cancelled = crate::datafusion::migration_tasks::get_task(&self.db, task_id)
                    .ok()
                    .flatten()
                    .map(|t| matches!(t.status, TaskStatus::Paused | TaskStatus::Cancelled))
                    .unwrap_or(false);

                if !was_cancelled {
                    // 正常完成：把最终跳过行数持久化到任务
                    if stats.rows_skipped > 0 {
                        // rows_processed 已在回调中更新，这里仅补 rows_skipped
                        if let Ok(Some(t)) =
                            crate::datafusion::migration_tasks::get_task(&self.db, task_id)
                        {
                            let _ = crate::datafusion::migration_tasks::update_task_progress(
                                &self.db,
                                task_id,
                                t.rows_processed,
                                t.rows_skipped + stats.rows_skipped,
                                t.last_offset,
                            );
                        }
                    }
                    if let Err(e) =
                        update_task_status(&self.db, task_id, TaskStatus::Completed)
                    {
                        tracing::warn!(error = %e, task_id, "更新任务状态为 Completed 失败");
                    }

                    // 记录版本（Plan3 九）
                    let version_id = format!("ver_{}", Utc::now().format("%Y%m%d_%H%M%S"));
                    let write_mode_str = match write_mode {
                        crate::datafusion::WriteMode::Append => "append",
                        crate::datafusion::WriteMode::Overwrite => "overwrite",
                        crate::datafusion::WriteMode::Upsert => "upsert",
                    };
                    let version = MigrationVersion {
                        version_id: version_id.clone(),
                        task_id: task_id.to_string(),
                        target_table: target_table.to_string(),
                        source: file_path.to_string(),
                        write_mode: write_mode_str.into(),
                        rows_processed: stats.rows_copied,
                        rows_skipped: stats.rows_skipped,
                        created_at: Utc::now().to_rfc3339(),
                        rollback_script: None,
                        note: Some(format!("自动生成于任务 {}", task_id)),
                    };
                    if let Err(e) = create_version(&self.db, &version) {
                        tracing::warn!(error = %e, version_id, "创建版本记录失败");
                    }
                }
                tracing::info!(
                    task_id,
                    target_table,
                    rows_copied = stats.rows_copied,
                    rows_skipped = stats.rows_skipped,
                    cancelled = was_cancelled,
                    "迁移任务执行结束"
                );
                Ok(stats)
            }
            Err(e) => {
                let msg = format!("copy_engine 失败: {e}");
                let _ = fail_task(&self.db, task_id, &msg);
                Err(e)
            }
        }
    }

    /// 执行复制任务（外部表已注册，直接复制）。
    ///
    /// 内部创建新的 `PksSessionContext`。若外部表注册在另一个 context 上
    /// （如 HTTP handler 注册后 `tokio::spawn`），请改用 [`execute_copy_with_ctx`]。
    ///
    /// 与 `execute_import` 的区别：
    /// - 不注册源文件（外部表已通过 `/api/foreign/register` 或其它方式注册）
    /// - 不注销临时表
    pub async fn execute_copy(
        &self,
        task_id: &str,
        external_table: &str,
        target_table: &str,
        write_mode: WriteMode,
    ) -> PksResult<CopyStats> {
        let ctx = PksSessionContext::new(&self.db);
        self.run_copy_core(&ctx, task_id, external_table, target_table, write_mode)
            .await
    }

    /// 执行复制任务——使用调用方已注册外部表的 context。
    ///
    /// 解决跨 context 问题：HTTP handler 注册外部表后 `tokio::spawn`，
    /// 原来的 `execute_copy` 内部新建 context 看不到已注册的表。
    /// 本方法直接复用调用方的 context，无需重新注册。
    pub async fn execute_copy_with_ctx(
        &self,
        ctx: &PksSessionContext,
        task_id: &str,
        external_table: &str,
        target_table: &str,
        write_mode: WriteMode,
    ) -> PksResult<CopyStats> {
        self.run_copy_core(ctx, task_id, external_table, target_table, write_mode)
            .await
    }

    /// 复制核心逻辑（断点续传 + 进度回调 + 取消检查 + 终态/版本记录）。
    ///
    /// 由 `execute_copy` 和 `execute_copy_with_ctx` 共用。
    async fn run_copy_core(
        &self,
        ctx: &PksSessionContext,
        task_id: &str,
        external_table: &str,
        target_table: &str,
        write_mode: WriteMode,
    ) -> PksResult<CopyStats> {
        // 1. 标记 Running
        if let Err(e) = update_task_status(&self.db, task_id, TaskStatus::Running) {
            tracing::warn!(error = %e, task_id, "更新任务状态为 Running 失败（继续执行）");
        }

        // 2. 读取断点续传起点
        let start_offset = crate::datafusion::migration_tasks::get_task(&self.db, task_id)
            .ok()
            .flatten()
            .map(|t| t.last_offset)
            .unwrap_or(0);

        // 3. 构建 CopyEngine（context 由调用方提供）
        let copy_engine = CopyEngine::new(&self.db, ctx);

        // 4. 探测源数据总行数（断点续传场景下不重算）
        if start_offset == 0 {
            let total_rows = match count_source_rows(ctx, external_table).await {
                Ok(n) => n,
                Err(e) => {
                    tracing::warn!(error = %e, task_id, "探测源行数失败，进度条将显示相对进度");
                    0
                }
            };
            if total_rows > 0 {
                if let Err(e) = crate::datafusion::migration_tasks::set_task_total_rows(
                    &self.db,
                    task_id,
                    total_rows,
                ) {
                    tracing::warn!(error = %e, task_id, "写入 total_rows 失败（不影响复制）");
                }
            }
        }

        // 5. 可取消 + 断点续传复制
        let db_for_progress = Arc::clone(&self.db);
        let task_id_owned = task_id.to_string();
        let db_for_cancel = Arc::clone(&self.db);
        let task_id_cancel = task_id.to_string();
        let result = copy_engine
            .copy_cancellable(
                external_table,
                target_table,
                "1=1",
                write_mode,
                start_offset,
                &move |rows_processed: i64| {
                    if let Err(e) = update_task_progress(
                        &db_for_progress,
                        &task_id_owned,
                        rows_processed,
                        0,
                        rows_processed,
                    ) {
                        tracing::warn!(error = %e, "更新任务进度失败（不影响复制）");
                    }
                },
                &move || {
                    match crate::datafusion::migration_tasks::get_task(&db_for_cancel, &task_id_cancel) {
                        Ok(Some(task)) => matches!(
                            task.status,
                            TaskStatus::Paused | TaskStatus::Cancelled
                        ),
                        _ => false,
                    }
                },
            )
            .await;

        // 6. 更新任务终态（无需注销临时表）
        match result {
            Ok(stats) => {
                let was_cancelled = crate::datafusion::migration_tasks::get_task(&self.db, task_id)
                    .ok()
                    .flatten()
                    .map(|t| matches!(t.status, TaskStatus::Paused | TaskStatus::Cancelled))
                    .unwrap_or(false);

                if !was_cancelled {
                    if stats.rows_skipped > 0 {
                        if let Ok(Some(t)) =
                            crate::datafusion::migration_tasks::get_task(&self.db, task_id)
                        {
                            let _ = crate::datafusion::migration_tasks::update_task_progress(
                                &self.db,
                                task_id,
                                t.rows_processed,
                                t.rows_skipped + stats.rows_skipped,
                                t.last_offset,
                            );
                        }
                    }
                    if let Err(e) =
                        update_task_status(&self.db, task_id, TaskStatus::Completed)
                    {
                        tracing::warn!(error = %e, task_id, "更新任务状态为 Completed 失败");
                    }

                    // 记录版本
                    let version_id = format!("ver_{}", Utc::now().format("%Y%m%d_%H%M%S"));
                    let write_mode_str = match write_mode {
                        crate::datafusion::WriteMode::Append => "append",
                        crate::datafusion::WriteMode::Overwrite => "overwrite",
                        crate::datafusion::WriteMode::Upsert => "upsert",
                    };
                    let version = MigrationVersion {
                        version_id: version_id.clone(),
                        task_id: task_id.to_string(),
                        target_table: target_table.to_string(),
                        source: external_table.to_string(),
                        write_mode: write_mode_str.into(),
                        rows_processed: stats.rows_copied,
                        rows_skipped: stats.rows_skipped,
                        created_at: Utc::now().to_rfc3339(),
                        rollback_script: Some(format!("DELETE FROM {} WHERE 1=1", target_table)),
                        note: Some(format!("数据库直连导入: {} -> {}", external_table, target_table)),
                    };
                    if let Err(e) = create_version(&self.db, &version) {
                        tracing::warn!(error = %e, version_id, "创建版本记录失败");
                    }
                }

                tracing::info!(
                    task_id,
                    target_table,
                    rows_copied = stats.rows_copied,
                    rows_skipped = stats.rows_skipped,
                    cancelled = was_cancelled,
                    "迁移任务执行结束"
                );
                Ok(stats)
            }
            Err(e) => {
                let msg = format!("copy_engine 失败: {e}");
                let _ = fail_task(&self.db, task_id, &msg);
                Err(e)
            }
        }
    }

}

/// 探测外部表（已注册为 DataFusion catalog）的总行数。
/// 用于在迁移开始前填入 task.total_rows，让进度条百分比有效。
async fn count_source_rows(
    ctx: &crate::datafusion::PksSessionContext,
    table: &str,
) -> crate::error::PksResult<i64> {
    let sql = format!("SELECT COUNT(*) AS cnt FROM {}", quote_ident(table));
    let batches = ctx
        .sql(&sql)
        .await
        .map_err(|e| crate::error::PksError::StorageError(format!("COUNT 查询失败: {e}")))?;
    let batch = batches
        .first()
        .ok_or_else(|| crate::error::PksError::StorageError("COUNT 结果为空".into()))?;
    if batch.num_columns() == 0 || batch.num_rows() == 0 {
        return Ok(0);
    }
    use datafusion::arrow::array::Array;
    let col = batch.column(0);
    let any = col.as_any();
    if let Some(arr) = any.downcast_ref::<datafusion::arrow::array::Int64Array>() {
        if arr.is_null(0) {
            return Ok(0);
        }
        return Ok(arr.value(0));
    }
    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::datafusion::migration_tasks::{
        create_task, generate_task_id, get_task, MigrationTask,
    };
    use datafusion::arrow::array::{Float64Array, Int64Array, RecordBatch, StringArray};
    use datafusion::arrow::datatypes::{DataType, Field, Schema, SchemaRef};
    use datafusion::datasource::{MemTable, TableProvider};
    use tempfile::NamedTempFile;

    /// 创建临时 CSV 文件（使用 NamedTempFile，drop 时自动删除，避免泄漏到 /tmp）。
    fn make_csv(rows: usize) -> NamedTempFile {
        let mut content = String::from("id,name,score\n");
        for i in 1..=rows {
            content.push_str(&format!("{i},user_{i},{}\n", (i * 10) as f64));
        }
        let mut tmp = tempfile::Builder::new()
            .suffix(".csv")
            .tempfile()
            .expect("create temp csv");
        use std::io::Write;
        tmp.write_all(content.as_bytes()).expect("write temp csv");
        tmp
    }

    #[tokio::test]
    async fn execute_import_completes_task() {
        let db = PksDb::open_memory().unwrap();
        let executor = MigrationExecutor::new(Arc::new(db));

        let csv_path = make_csv(3);
        let csv_str = csv_path.path().to_str().unwrap().to_string();
        let task = MigrationTask {
            task_id: generate_task_id(),
            name: "test import".into(),
            source: csv_str.clone().into(),
            target: "exec_target".into(),
            write_mode: "overwrite".into(),
            condition: "1=1".into(),
            status: TaskStatus::Pending,
            rows_processed: 0,
            total_rows: 3,
            rows_skipped: 0,
            last_offset: 0,
            batch_size: 10000,
            created_at: chrono::Utc::now().to_rfc3339(),
            started_at: None,
            completed_at: None,
            error_message: None,
        };
        let task_id = task.task_id.clone();
        create_task(&executor.db, &task).unwrap();

        let stats = executor
            .execute_import(
                &task_id,
                &csv_str,
                "csv",
                "exec_target",
                WriteMode::Overwrite,
            )
            .await
            .unwrap();

        assert_eq!(stats.rows_copied, 3, "应复制 3 行");

        // 任务应已完成
        let final_task = get_task(&executor.db, &task_id).unwrap().unwrap();
        assert_eq!(final_task.status, TaskStatus::Completed);
        assert!(final_task.completed_at.is_some());
    }

    #[tokio::test]
    async fn execute_import_fails_on_bad_file() {
        let db = PksDb::open_memory().unwrap();
        let executor = MigrationExecutor::new(Arc::new(db));

        let task = MigrationTask {
            task_id: generate_task_id(),
            name: "bad import".into(),
            source: "/nonexistent/bad.csv".into(),
            target: "bad_target".into(),
            write_mode: "overwrite".into(),
            condition: "1=1".into(),
            status: TaskStatus::Pending,
            rows_processed: 0,
            total_rows: 0,
            rows_skipped: 0,
            last_offset: 0,
            batch_size: 10000,
            created_at: chrono::Utc::now().to_rfc3339(),
            started_at: None,
            completed_at: None,
            error_message: None,
        };
        let task_id = task.task_id.clone();
        create_task(&executor.db, &task).unwrap();

        let result = executor
            .execute_import(&task_id, "/nonexistent/bad.csv", "csv", "bad_target", WriteMode::Overwrite)
            .await;

        assert!(result.is_err(), "不存在的文件应返回错误");

        // 任务应标记为失败
        let final_task = get_task(&executor.db, &task_id).unwrap().unwrap();
        assert_eq!(final_task.status, TaskStatus::Failed);
        assert!(final_task.error_message.is_some());
    }

    #[tokio::test]
    async fn execute_copy_with_mem_table() {
        let db = PksDb::open_memory().unwrap();
        let executor = MigrationExecutor::new(Arc::new(db));

        // 构造一个含 3 行数据的 MemTable（schema: id Int64, name Utf8, score Float64）
        let schema = Arc::new(Schema::new(vec![
            Field::new("id", DataType::Int64, false),
            Field::new("name", DataType::Utf8, false),
            Field::new("score", DataType::Float64, false),
        ]));
        let batch = RecordBatch::try_new(
            schema.clone(),
            vec![
                Arc::new(Int64Array::from(vec![1, 2, 3])),
                Arc::new(StringArray::from(vec!["a", "b", "c"])),
                Arc::new(Float64Array::from(vec![1.0, 2.0, 3.0])),
            ],
        )
        .unwrap();
        let provider = Arc::new(
            MemTable::try_new(schema.clone(), vec![vec![batch]]).unwrap(),
        );

        // 通过测试辅助方法注册为外部表（跳过真实数据库连接）
        let ctx = PksSessionContext::new(&executor.db);
        ctx.register_mem_external_table("__mem_source", provider, false)
            .unwrap();

        let task = MigrationTask {
            task_id: generate_task_id(),
            name: "test copy".into(),
            source: "__mem_source".into(),
            target: "copy_target".into(),
            write_mode: "overwrite".into(),
            condition: "1=1".into(),
            status: TaskStatus::Pending,
            rows_processed: 0,
            total_rows: 3,
            rows_skipped: 0,
            last_offset: 0,
            batch_size: 10000,
            created_at: chrono::Utc::now().to_rfc3339(),
            started_at: None,
            completed_at: None,
            error_message: None,
        };
        let task_id = task.task_id.clone();
        create_task(&executor.db, &task).unwrap();

        let stats = executor
            .execute_copy_with_ctx(&ctx, &task_id, "__mem_source", "copy_target", WriteMode::Overwrite)
            .await
            .unwrap();

        assert_eq!(stats.rows_copied, 3, "应复制 3 行");

        // 任务应已完成
        let final_task = get_task(&executor.db, &task_id).unwrap().unwrap();
        assert_eq!(final_task.status, TaskStatus::Completed);
        assert!(final_task.completed_at.is_some());
    }
}

