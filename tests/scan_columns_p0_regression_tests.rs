//! P0 列直出回归测试：`scan_columns` 与 `scan`/`scan_projected` 行路径交叉验证。
//!
//! P0 改造（列直出）改变了 SQL 读路径的数据通道：PAX 列块 → `ColumnarChunk` →
//! Arrow（不经 `Vec<Row>` 行物化）。本测试锁定「快而不能错」：
//!
//! 1. `scan_columns` 全列/投影 输出与 `scan`/`scan_projected` 逐行逐值一致
//! 2. 多 PAX 块场景（>BLOCK_SIZE=1024 行触发块旋转/批量列写路径）
//! 3. 删除位图：删除的行不出现在 `scan_columns`（防幻影）
//! 4. bitcask 热区覆盖：同 key 热区新值覆盖 pax 旧值（去重语义与 scan() 一致）
//! 5. DataFusion 端到端：provider 列直出路径的 SELECT 行数与值正确
#![cfg(feature = "sql-full")]

use pks_db::PksDb;
use pks_db::auth::{Principal, scope_principal};
use pks_db::datafusion::PksSessionContext;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::pks_backend::{ColumnarChunk, StorageBackend};
use serde_json::json;
use std::collections::HashMap;

/// 测试表：PK + 数值 + 字符串 + Decimal（覆盖主要类型路径）
fn chunk_entity() -> EntityDef {
    EntityDef {
        table_name: "chunk_test".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "c_id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "c_qty".into(),
                field_type: FieldType::I64,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "c_price".into(),
                field_type: FieldType::Decimal {
                    precision: 15,
                    scale: 2,
                },
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "c_name".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

/// 值归一化：可 parse 为 f64 的字符串按数值比较（Decimal 列行路径存 SQL 原样
/// "101" vs 列路径 Decimal128 canonical "1.01"——数值等价、Display 形态不同，
/// plan28 Decimal 原生 i128 后这是预期行为，不是回归）。
fn normalize_val(s: &str) -> String {
    match s.parse::<f64>() {
        Ok(n) => format!("{n:.6}"),
        Err(_) => s.to_string(),
    }
}

/// ColumnarChunk 集合 → key→(列名→值字符串) 映射（对比用；值统一 Display 化）。
/// 排除 `_pks_uid`：该列由后台 spawn_blocking 异步回填（executor/uid.rs，
/// 与业务事务原子性无关、不承诺写后立即可见），两条 scan 之间回填进度可能推进，
/// 对比它测的是回填时序而非列直出正确性。
fn chunks_to_map(chunks: &[ColumnarChunk]) -> HashMap<i64, HashMap<String, String>> {
    let mut out: HashMap<i64, HashMap<String, String>> = HashMap::new();
    for ch in chunks {
        for (row, key) in ch.keys.iter().enumerate() {
            let entry = out.entry(*key).or_default();
            for (ci, fname) in ch.field_names.iter().enumerate() {
                if fname == "_pks_uid" {
                    continue;
                }
                let v = ch.columns[ci].get_compact(row);
                entry.insert(
                    fname.clone(),
                    match v {
                        pks_db::storage::pks_backend::CompactValue::Null => "null".into(),
                        other => normalize_val(&other.to_string()),
                    },
                );
            }
        }
    }
    out
}

/// 行路径同样的映射（对比基准；同样排除 `_pks_uid`，见 chunks_to_map 注释）
fn rows_to_map(
    rows: &[pks_db::storage::pks_backend::Row],
    field_names: &[String],
) -> HashMap<i64, HashMap<String, String>> {
    let mut out: HashMap<i64, HashMap<String, String>> = HashMap::new();
    for r in rows {
        let entry = out.entry(r.key).or_default();
        for fname in field_names {
            if fname == "_pks_uid" {
                continue;
            }
            let v = r
                .field_names
                .iter()
                .position(|n| n == fname)
                .and_then(|i| r.values.get(i));
            entry.insert(
                fname.clone(),
                match v {
                    None => "null".into(),
                    Some(pks_db::storage::pks_backend::CompactValue::Null) => "null".into(),
                    Some(other) => normalize_val(&other.to_string()),
                },
            );
        }
    }
    out
}

const ALL_FIELDS: &[&str] = &["c_id", "c_qty", "c_price", "c_name"];

fn names(fields: &[&str]) -> Vec<String> {
    fields.iter().map(|s| s.to_string()).collect()
}

/// 主交叉验证：多块（2500 行 > 2×BLOCK_SIZE）+ 删除 + 热区覆盖。
#[tokio::test]
async fn scan_columns_cross_validate_with_row_paths() {
    let db = PksDb::open_memory().expect("open_memory");
    db.create_table(chunk_entity()).expect("create table");

    // ── 写入 2500 行（触发多 PAX 块 + 批量列写路径 ≥8192 不满足 → bitcask 热区+旋转混合）
    let admin = Principal::super_admin("p0-regression");
    scope_principal(Some(admin), async {
        let mut batch = Vec::new();
        for i in 0..2500i64 {
            batch.push(json!({
                "c_id": i,
                "c_qty": i * 3 % 97,
                "c_price": format!("{}.{:02}", i % 1000, i % 100),
                "c_name": format!("name-{}", i % 26),
            }));
        }
        // 分批 500 行（与 bench 相同的 DSQP Insert 批量路径）
        for chunk in batch.chunks(500) {
            let resp = db
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "chunk_test".into(),
                    data: json!(chunk),
                    ..Default::default()
                })
                .expect("insert req");
            assert_eq!(resp.status, "success", "{:?}", resp.error);
        }
    })
    .await;

    // ── 交叉验证 1：全列
    // 注：create_table 自动注入 _pks_uid 系统列（engine/mod.rs，数据湖语义），
    // 所以「全列」基准以行路径 rows 自带的 field_names 为准（含系统列），
    // scan_columns(fields=[]) 输出表 schema 全列——两者必须同一列集。
    let rows = db.storage().scan("chunk_test").expect("scan");
    assert_eq!(rows.len(), 2500, "行路径全扫应 2500 行");
    let row_field_names: Vec<String> = rows.first().expect("行非空").field_names.as_ref().clone();
    let chunks = db
        .storage()
        .scan_columns("chunk_test", &[])
        .expect("scan_columns all");
    assert!(
        chunks.iter().all(|c| c.is_consistent()),
        "所有 chunk 内部一致（columns 与 keys 等长）"
    );
    let chunk_rows: usize = chunks.iter().map(|c| c.num_rows()).sum();
    assert_eq!(chunk_rows, 2500, "列直出总行数应 = 2500，实际 {chunk_rows}");
    // chunk 列集（首个 chunk）与行路径 field_names 一致
    if let Some(first) = chunks.first() {
        assert_eq!(
            first.field_names, row_field_names,
            "列直出全列输出应与行路径列集一致（含 _pks_uid 系统列）"
        );
    }
    let map_cols = chunks_to_map(&chunks);
    let map_rows = rows_to_map(&rows, &row_field_names);
    assert_eq!(map_cols, map_rows, "全列：列直出与行路径逐行逐值一致");

    // ── 交叉验证 2：投影子集（列裁剪路径）
    let proj = names(&["c_id", "c_price"]);
    let rows_p = db
        .storage()
        .scan_projected("chunk_test", &proj)
        .expect("scan_projected");
    let chunks_p = db
        .storage()
        .scan_columns("chunk_test", &proj)
        .expect("scan_columns projected");
    let sum_p: usize = chunks_p.iter().map(|c| c.num_rows()).sum();
    assert_eq!(sum_p, rows_p.len(), "投影行数一致");
    assert_eq!(chunks_to_map(&chunks_p), rows_to_map(&rows_p, &proj));

    // ── 交叉验证 3：删除后无幻影（delete → 位图 → 列直出不出现）
    scope_principal(Some(Principal::super_admin("p0-regression")), async {
        for key in [7i64, 1023, 1024, 2048, 2499] {
            let mut filters = std::collections::HashMap::new();
            filters.insert("c_id".to_string(), json!(key));
            let resp = db
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Delete,
                    table: "chunk_test".into(),
                    filters,
                    ..Default::default()
                })
                .expect("delete req");
            assert_eq!(resp.status, "success", "delete {key}: {:?}", resp.error);
        }
    })
    .await;
    let rows_d = db.storage().scan("chunk_test").expect("scan after delete");
    let chunks_d = db
        .storage()
        .scan_columns("chunk_test", &[])
        .expect("scan_columns after delete");
    assert_eq!(rows_d.len(), 2495, "行路径删后 2495");
    let sum_d: usize = chunks_d.iter().map(|c| c.num_rows()).sum();
    assert_eq!(sum_d, 2495, "列直出删后 2495（无幻影）");
    let deleted: Vec<i64> = [7, 1023, 1024, 2048, 2499].to_vec();
    for ch in &chunks_d {
        assert!(
            ch.keys.iter().all(|k| !deleted.contains(k)),
            "被删 key 不应出现在列直出"
        );
    }

    // ── 交叉验证 4：热区覆盖（update 写热区 → 热区版本赢，与 scan() 语义一致）
    scope_principal(Some(Principal::super_admin("p0-regression")), async {
        let mut filters = std::collections::HashMap::new();
        filters.insert("c_id".to_string(), json!(100));
        let resp = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Update,
                table: "chunk_test".into(),
                filters,
                data: json!({ "c_name": "UPDATED" }),
                ..Default::default()
            })
            .expect("update req");
        assert_eq!(resp.status, "success", "{:?}", resp.error);
    })
    .await;
    let rows_u = db.storage().scan("chunk_test").expect("scan after update");
    let chunks_u = db
        .storage()
        .scan_columns("chunk_test", &[])
        .expect("scan_columns after update");
    let row_fields_u: Vec<String> = rows_u.first().expect("行非空").field_names.as_ref().clone();
    assert_eq!(
        chunks_to_map(&chunks_u),
        rows_to_map(&rows_u, &row_fields_u),
        "update 后两路径仍逐值一致"
    );
    // 100 行的 c_name 必须是 UPDATED（两条路径同值——若热区去重坏，会出现两行 100）
    let map_u = chunks_to_map(&chunks_u);
    let key100 = map_u.get(&100).expect("key 100 存在");
    assert_eq!(key100.get("c_name").map(String::as_str), Some("UPDATED"));
    // 去重守卫：key=100 只出现一次
    let count_100 = map_u.keys().filter(|k| **k == 100).count();
    assert_eq!(count_100, 1, "热区覆盖后 key=100 不应重复");
}

/// DataFusion 端到端：provider 列直出路径的 SQL 查询正确性。
#[tokio::test]
async fn provider_scan_columns_end_to_end_sql() {
    let db = PksDb::open_memory().expect("open_memory");
    db.create_table(chunk_entity()).expect("create table");

    scope_principal(Some(Principal::super_admin("p0-regression")), async {
        let batch: Vec<_> = (0..300i64)
            .map(|i| {
                json!({
                    "c_id": i,
                    "c_qty": i,
                    "c_price": format!("{}.50", i),
                    "c_name": format!("n{}", i % 10),
                })
            })
            .collect();
        for chunk in batch.chunks(100) {
            let resp = db
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "chunk_test".into(),
                    data: json!(chunk),
                    ..Default::default()
                })
                .expect("insert");
            assert_eq!(resp.status, "success");
        }
    })
    .await;

    let ctx = PksSessionContext::new(&db);

    // COUNT(*)：行数守卫 + 值守卫（plan32 W2.5 起空投影走 scan_keys_pruned，
    // 列零接触——值错即快路径行集错）
    let batches = ctx
        .sql("SELECT COUNT(*) FROM chunk_test")
        .await
        .expect("count");
    let total: usize = batches.iter().map(|b| b.num_rows()).sum();
    assert_eq!(total, 1);
    let count_val: i64 = batches
        .iter()
        .map(|b| {
            b.column(0)
                .as_any()
                .downcast_ref::<datafusion::arrow::array::Int64Array>()
                .expect("COUNT(*) 输出 Int64")
                .value(0)
        })
        .sum();
    assert_eq!(count_val, 300, "count(*) 值 = 插入 300 行");

    // 投影 + 过滤 + 聚合（列直出 → Arrow → executor 全链路）
    let batches = ctx
        .sql("SELECT c_name, COUNT(*), SUM(c_qty) FROM chunk_test WHERE c_qty < 100 GROUP BY c_name ORDER BY c_name")
        .await
        .expect("group by");
    assert_eq!(
        batches.iter().map(|b| b.num_rows()).sum::<usize>(),
        10,
        "10 个分组"
    );

    // 值抽查：SUM(c_qty) for n0..n9 各 = sum of i where i%10==g and i<100
    let expected_n0: i64 = (0..100i64).filter(|i| i % 10 == 0).sum();
    let batches = ctx
        .sql("SELECT SUM(c_qty) FROM chunk_test WHERE c_name = 'n0' AND c_qty < 100")
        .await
        .expect("sum");
    // 从 RecordBatch 取首行首列值
    use datafusion::arrow::array::Int64Array;
    let mut got: Option<i64> = None;
    for b in &batches {
        if b.num_rows() > 0 {
            let col = b.column(0);
            let arr = col.as_any().downcast_ref::<Int64Array>().expect("Int64 列");
            got = arr.value(0).into();
        }
    }
    assert_eq!(got, Some(expected_n0), "SUM 值与手算一致（列直出无值损坏）");
}
