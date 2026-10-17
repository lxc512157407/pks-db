//! TLP / 值语义 / JOIN 等价蜕变测试辅助（plan41 V1+）
//!
//! 三类蜕变关系共享同一套 helper：
//! - 内存库构造 + 超管身份（RBAC fail-closed）
//! - 随机数据生成（proptest strategy）
//! - SQL 执行 + 结果归一化（排序后比较，消除执行顺序不确定性）

use std::sync::Arc;

use pks_db::auth::{Principal, principal_context::scope_with_auth_sync};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::datafusion::PksSessionContext;
use proptest::prelude::*;
use proptest::test_runner::TestCaseError;
pub use serde_json::{json, Value};
use std::collections::HashMap;

pub use pks_db::engine::PksDb;

/// 在超管身份下执行闭包（返回闭包的结果）。
pub fn with_super_admin<F: FnOnce() -> R, R>(f: F) -> R {
    scope_with_auth_sync(Some(Principal::super_admin("tlp-harness")), None, f)
}

/// proptest 专用：返回 `Result<R, TestCaseError>`，使 `?` / `prop_assert!` 能在闭包内自然流动。
pub fn with_super_admin_result<F, R>(f: F) -> Result<R, TestCaseError>
where
    F: FnOnce() -> Result<R, TestCaseError>,
{
    scope_with_auth_sync(Some(Principal::super_admin("tlp-harness")), None, f)
}

/// 极简两列 KV 表（id, val），用于值语义探针。
pub fn kv_entity(table: &str) -> EntityDef {
    EntityDef {
        table_name: table.into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "val".into(),
                field_type: FieldType::F64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// TLP 三列表（id, x, y）：x 可 NULL，y 可 NULL。
pub fn tlp_entity() -> EntityDef {
    EntityDef {
        table_name: "tlp_t".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "x".into(),
                field_type: FieldType::F64,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "y".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// JOIN 等价两表（t1(a,b), t2(b,c)），b 为 JOIN 键。
pub fn join_t1_entity() -> EntityDef {
    EntityDef {
        table_name: "j1".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "a".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "b".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

pub fn join_t2_entity() -> EntityDef {
    EntityDef {
        table_name: "j2".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "b".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "c".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 打开内存库并建表（幂等：先 DELETE 全表再 INSERT）。
pub fn open_db_with(entity: &EntityDef) -> PksDb {
    let db = PksDb::open_memory().expect("open_memory");
    with_super_admin(|| {
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Delete,
            table: entity.table_name.clone(),
            ..Default::default()
        });
        db.create_table(entity.clone()).expect("create table");
    });
    db
}

/// 打开内存库并建两张表（用于 JOIN 测试）。
pub fn open_db_with_two(e1: &EntityDef, e2: &EntityDef) -> PksDb {
    let db = PksDb::open_memory().expect("open_memory");
    with_super_admin(|| {
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Delete,
            table: e1.table_name.clone(),
            ..Default::default()
        });
        db.create_table(e1.clone()).expect("create table 1");
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Delete,
            table: e2.table_name.clone(),
            ..Default::default()
        });
        db.create_table(e2.clone()).expect("create table 2");
    });
    db
}

/// 向表写入 proptest 生成的 Value 行（自动提交，非事务）。
pub fn insert_rows(db: &PksDb, table: &str, rows: &[Value]) {
    with_super_admin(|| {
        for chunk in rows.chunks(500) {
            let req = DsqpRequest {
                operation: DsqpOperation::Insert,
                table: table.into(),
                data: json!(chunk),
                ..Default::default()
            };
            db.execute(&req).expect("insert failed");
        }
    });
}

/// 执行 SQL 返回排序后的字符串矩阵（与 tpch_bench.rs batches_to_sorted_matrix 同口径）。
pub fn query_sorted_matrix(db: &PksDb, sql: &str) -> Vec<Vec<String>> {
    let rt = tokio::runtime::Runtime::new().expect("create tokio runtime");
    with_super_admin(|| {
        let ctx = PksSessionContext::new(db);
        let batches: Vec<datafusion::arrow::record_batch::RecordBatch> = rt
            .block_on(async {
                ctx.sql(sql).await.expect("sql failed")
            });
        let mut rows: Vec<Vec<String>> = Vec::new();
        for b in &batches {
            for r in 0..b.num_rows() {
                let mut row: Vec<String> = Vec::new();
                for c in 0..b.num_columns() {
                    let col = b.column(c);
                    if col.is_null(r) {
                        row.push("\u{0}NULL".to_string());
                    } else {
                        use datafusion::arrow::array::{AsArray, StringArray};
                        match col.data_type() {
                            datafusion::arrow::datatypes::DataType::Float64 => {
                                let v = col.as_any().downcast_ref::<datafusion::arrow::array::Float64Array>().unwrap().value(r);
                                row.push(format!("{v:.17e}"));
                            }
                            datafusion::arrow::datatypes::DataType::Int64 => {
                                let v = col.as_any().downcast_ref::<datafusion::arrow::array::Int64Array>().unwrap().value(r);
                                row.push(v.to_string());
                            }
                            datafusion::arrow::datatypes::DataType::Utf8 => {
                                let v = col.as_any().downcast_ref::<datafusion::arrow::array::StringArray>().unwrap().value(r);
                                row.push(v.to_string());
                            }
                            _ => row.push(format!("<{col:?}>")),
                        }
                    }
                }
                rows.push(row);
            }
        }
        rows.sort();
        rows
    })
}

/// 两矩阵逐格 diff，返回首个差异描述（None = 全等）。
pub fn diff_matrices(a: &[Vec<String>], b: &[Vec<String>]) -> Option<String> {
    if a.len() != b.len() {
        return Some(format!("行数 {} vs {}", a.len(), b.len()));
    }
    for (i, (ra, rb)) in a.iter().zip(b.iter()).enumerate() {
        if ra.len() != rb.len() {
            return Some(format!("第 {i} 行列数 {} vs {}", ra.len(), rb.len()));
        }
        for (j, (ca, cb)) in ra.iter().zip(rb.iter()).enumerate() {
            let equal = if let (Ok(x), Ok(y)) = (ca.parse::<f64>(), cb.parse::<f64>()) {
                // "NaN"/"inf" 等字符串也能 parse 成 f64（Rust 语义），而
                // NaN-NaN=NaN、inf-inf=NaN 使容差比较恒 false——两个相同
                // 渲染被误判不等（夜巡 random_sql_reexecution_deterministic
                // 实锤：'NaN' vs 'NaN'）。相同浮点值（含 inf 同号）与双 NaN 判等。
                (x.is_nan() && y.is_nan())
                    || x == y
                    || {
                        let scale = x.abs().max(y.abs()).max(1.0);
                        (x - y).abs() <= 1e-9 * scale
                    }
            } else {
                ca == cb
            };
            if !equal {
                return Some(format!("行{i} 列{j}: '{ca}' vs '{cb}'"));
            }
        }
    }
    None
}

// ── Proptest strategies ─────────────────────────────────────────────

/// 可 NULL 的 f64：90% 非 NULL，范围 [-1000, 1000]。
pub fn nullable_f64() -> impl Strategy<Value = Option<f64>> {
    prop::option::of((-1000.0..1000.0).boxed())
}

/// 非 NULL 的 f64：范围 [-1000, 1000]。
pub fn non_null_f64() -> impl Strategy<Value = f64> {
    (-1000.0..1000.0).boxed()
}

/// TLP 表批生成器（id, x, y）。PK 段必须是 0..10000 的无重复排列：引擎按
/// PG COPY FROM 语义拒绝批内重复主键（insert_persist.rs persist_insert_batch），
/// 有重复的输入是非法输入而非引擎缺陷。id 值域与原 `0i64..10000` 逐行独立
/// 采样一致（无重复采样不改变值的分布宽度，x/y 独立性不变）。
pub fn tlp_rows(n: std::ops::Range<usize>) -> impl Strategy<Value = Vec<Value>> {
    (
        prop::collection::vec((nullable_f64(), nullable_string()), n),
        proptest::strategy::Just((0..10000).collect::<Vec<i64>>()).prop_shuffle(),
    )
        .prop_map(|(rows, ids)| {
            rows.into_iter()
                .zip(ids)
                .map(|((x, y), id)| json!({"id": id, "x": x, "y": y}))
                .collect()
        })
}

/// JOIN 表 j1 批生成器（a, b）。a 是主键，批内须无重复（同 tlp_rows 理由）。
pub fn j1_rows(n: std::ops::Range<usize>) -> impl Strategy<Value = Vec<Value>> {
    (
        prop::collection::vec(0i64..1000, n),
        proptest::strategy::Just((0..1000).collect::<Vec<i64>>()).prop_shuffle(),
    )
        .prop_map(|(bs, ids)| {
            bs.into_iter()
                .zip(ids)
                .map(|(b, a)| json!({"a": a, "b": b}))
                .collect()
        })
}

/// JOIN 表 j2 批生成器（b, c）。b 是主键，批内须无重复（同 tlp_rows 理由）。
pub fn j2_rows(n: std::ops::Range<usize>) -> impl Strategy<Value = Vec<Value>> {
    (
        prop::collection::vec(0i64..1000, n),
        proptest::strategy::Just((0..1000).collect::<Vec<i64>>()).prop_shuffle(),
    )
        .prop_map(|(cs, ids)| {
            cs.into_iter()
                .zip(ids)
                .map(|(c, b)| json!({"b": b, "c": c}))
                .collect()
        })
}

fn nullable_string() -> impl Strategy<Value = Option<String>> {
    prop::option::of(
        prop::string::string_regex(r"[a-zA-Z0-9]{0,20}").unwrap().boxed(),
    )
}

// ── 辅助：单值聚合查询 ───────────────────────────────────────────────

/// 执行聚合 SQL 返回第一个 f64 值。
pub fn get_single_f64(db: &PksDb, sql: &str) -> f64 {
    let m = query_sorted_matrix(db, sql);
    m.first()
        .and_then(|r| r.first())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0.0)
}

/// 执行聚合 SQL 返回第一个 i64 值。
pub fn get_single_i64(db: &PksDb, sql: &str) -> i64 {
    let m = query_sorted_matrix(db, sql);
    m.first()
        .and_then(|r| r.first())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}
