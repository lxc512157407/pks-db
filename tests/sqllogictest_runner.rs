//! sqllogictest 差分测试 runner（骨架）。
//!
//! 把 `.slt` 文件里的 SQL 喂给 PKS-DB 的 `PksSqlRouter`（DSQP 直译 +
//! DataFusion 复杂查询双路由），与期望输出比对。这是外部可执行差分验证
//! 的第一块拼图：后续可加 SQLite/DuckDB 做跨引擎对拍。
//!
//! 跑法（sql-full feature 门控，默认不编译）：
//! `cargo test --test sqllogictest_runner --features sql-full -- --test-threads=1`
//!
//! 样例文件：tests/slt/*.slt。新增用例往里加记录即可，无需改 runner。

#![cfg(feature = "sql-full")]

use std::path::PathBuf;

use async_trait::async_trait;
use pks_db::PksDb;
use pks_db::auth::{Principal, scope_principal};
use pks_db::datafusion::PksSqlRouter;
use sqllogictest::{AsyncDB, DBOutput, DefaultColumnType};
use std::sync::Arc;

/// 测试错误：携带失败 SQL 上下文（.slt 文件定位用）。
#[derive(Debug)]
struct PksSqlLogicError(String);

impl std::fmt::Display for PksSqlLogicError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::error::Error for PksSqlLogicError {}

/// PKS-DB 的 sqllogictest 适配器。
///
/// 身份说明：F1 后 RBAC fail-closed（public 仅 Select），DDL/DML 全部以
/// super_admin 身份执行（与 tests/dsqp_metamorphic.rs 同模式）——sqllogictest
/// 验证的是 SQL 语义正确性，不是权限矩阵（后者有专属攻击测试）。
struct PksSqlLogic {
    router: PksSqlRouter,
}

impl PksSqlLogic {
    fn new() -> Self {
        let db = Arc::new(PksDb::open_memory().expect("open in-memory db"));
        Self {
            router: PksSqlRouter::new(db),
        }
    }
}

#[async_trait]
impl AsyncDB for PksSqlLogic {
    type Error = PksSqlLogicError;
    type ColumnType = DefaultColumnType;

    async fn run(&mut self, sql: &str) -> Result<DBOutput<DefaultColumnType>, Self::Error> {
        // CREATE/INSERT/UPDATE/DELETE 等写语句返回 StatementComplete；
        // SELECT 走 execute_rows 取全部行（无 schema 元数据，统一按 Text 呈现）。
        let stmt_kind = sql.trim_start().to_ascii_uppercase();

        let rows = scope_principal(Some(Principal::super_admin("sqllogictest")), async {
            self.router.execute_rows(sql).await
        })
        .await
        .map_err(|e| PksSqlLogicError(format!("SQL 执行失败 [{sql}]: {e}")))?;

        if stmt_kind.starts_with("SELECT") {
            let rendered: Vec<Vec<String>> = rows
                .iter()
                .map(|row| {
                    // JSON 值统一字符串化（sqllogictest 输出协议是纯文本网格）。
                    // serde_json::to_string 对字符串会带引号，直接显示去掉。
                    match row {
                        serde_json::Value::Object(map) => map
                            .values()
                            .map(|v| match v {
                                serde_json::Value::String(s) => s.clone(),
                                other => other.to_string(),
                            })
                            .collect(),
                        other => vec![other.to_string()],
                    }
                })
                .collect();
            let n_cols = rendered.first().map(|r| r.len()).unwrap_or(0);
            Ok(DBOutput::Rows {
                types: vec![DefaultColumnType::Text; n_cols],
                rows: rendered,
            })
        } else {
            // 写语句：受影响行数（execute_rows 不返回，用 rows.len() 近似 DML 命中数）
            Ok(DBOutput::StatementComplete(rows.len() as u64))
        }
    }

    async fn shutdown(&mut self) {}

    fn engine_name(&self) -> &str {
        "pks-db"
    }
}

/// 逐文件跑 corpus/pks-native/ 下全部 .slt 样例。
///
/// （codeview 2026-09-29 修复：d8433cab 把 tests/slt/basis.slt 移到
/// corpus/pks-native/ 时漏改 runner 路径——tests/slt 目录已不存在，
/// 本测试在 fresh clone 上 `read_dir` 必炸，CI sqllogictest job 恒红。）
#[tokio::test]
async fn run_sqllogictest_suites() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("corpus/pks-native");
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .expect("corpus/pks-native 目录应存在")
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "slt"))
        .collect();
    files.sort();

    assert!(
        !files.is_empty(),
        "corpus/pks-native 应至少有一个 .slt 文件"
    );

    for file in files {
        let mut runner = sqllogictest::Runner::new(|| async { Ok::<_, PksSqlLogicError>(PksSqlLogic::new()) });
        runner
            .run_file_async(&file)
            .await
            .unwrap_or_else(|e| panic!("sqllogictest 失败 [{}]: {e}", file.display()));
    }
}
