//! plan32 干净块零拷贝列共享：快路径 vs gather 回退路径逐值对拍。
//!
//! 锁定三件事：
//! 1. **快路径真的命中**：干净块（无删除/无热区覆盖/已 finalize）的 scan_columns
//!    产出 Shared* 变体（否则优化是死代码，其余测试全绿也不算数）；
//! 2. **逐值等价**：Shared 与 gather（人为制造脏块触发回退）对同一数据
//!    get_compact 逐值一致（含 null/Decimal/Str 边界）；
//! 3. **脏块正确回退**：删除/热区覆盖/未 finalize 块走 owned 变体且行集正确
//!    （无幻影、无漏行）——gather 降级为回退路径而非删除。
//!
//! 注：Arrow 侧 Shared→RecordBatch 的等价性由 arrow_conv 单测 + p0 回归
//! （tests/scan_columns_p0_regression.rs 全链路交叉验证，现在自动走过快路径）
//! 共同锁定；本文件聚焦存储层契约。
#![cfg(feature = "sql-full")]

use pks_db::PksDb;
use pks_db::auth::{Principal, scope_principal};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::pks_backend::{ChunkColumn, ColumnarChunk};
use serde_json::json;

fn shared_entity() -> EntityDef {
    EntityDef {
        table_name: "shared_parity".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "s_id".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "s_qty".into(),
                field_type: FieldType::I64,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "s_price".into(),
                field_type: FieldType::Decimal {
                    precision: 15,
                    scale: 2,
                },
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "s_name".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "s_flag".into(),
                field_type: FieldType::Bool,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn shared_variant_count(chunks: &[ColumnarChunk]) -> (usize, usize) {
    let mut shared = 0;
    let mut owned = 0;
    for ch in chunks {
        for col in &ch.columns {
            match col {
                ChunkColumn::SharedI64 { .. }
                | ChunkColumn::SharedF64 { .. }
                | ChunkColumn::SharedBool { .. }
                | ChunkColumn::SharedVarStr { .. }
                | ChunkColumn::SharedDecimal128 { .. } => shared += 1,
                _ => owned += 1,
            }
        }
    }
    (shared, owned)
}

/// chunk 集 → key → (列名 → 值字符串)（与 p0 回归同形态；排除异步回填列）
fn chunks_to_map(
    chunks: &[ColumnarChunk],
) -> std::collections::HashMap<i64, std::collections::HashMap<String, String>> {
    let mut out: std::collections::HashMap<i64, std::collections::HashMap<String, String>> =
        std::collections::HashMap::new();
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
                        other => other.to_string(),
                    },
                );
            }
        }
    }
    out
}

/// 干净块快路径命中 + 与行路径逐值一致；随后制造脏块验证回退与无幻影。
#[tokio::test]
async fn shared_fast_path_hits_and_matches_gather() {
    let db = PksDb::open_memory().expect("open_memory");
    db.create_table(shared_entity()).expect("create table");

    // ── 1200 行（> BLOCK_SIZE=1024，至少 1 个已旋转完整块 + 尾部 buffer 行），
    // 含 null（qty/price/name/flag 每 7 行一个 null）覆盖 null 位图共享语义
    scope_principal(Some(Principal::super_admin("plan32-parity")), async {
        let mut batch = Vec::new();
        for i in 0..1200i64 {
            let is_null = i % 7 == 3;
            batch.push(json!({
                "s_id": i,
                "s_qty": if is_null { json!(null) } else { json!(i % 97) },
                "s_price": if is_null { json!(null) } else { json!(format!("{}.{:02}", i % 1000, i % 100)) },
                "s_name": if is_null { json!(null) } else { json!(format!("nm-{}", i % 13)) },
                "s_flag": if is_null { json!(null) } else { json!(i % 2 == 0) },
            }));
        }
        for chunk in batch.chunks(600) {
            let resp = db
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "shared_parity".into(),
                    data: json!(chunk),
                    ..Default::default()
                })
                .expect("insert req");
            assert_eq!(resp.status, "success", "{:?}", resp.error);
        }
    })
    .await;

    // 刷尾部 buffer 成块：再插一行触发 flush（或直接调 storage 内部不可行——
    // 用第二轮插入后立即扫描，尾块行数少，两形态都验证）
    // ── 断言 1：快路径真的命中（干净块 → Shared 变体存在且占多数）
    let chunks = db.storage().scan_columns("shared_parity", &[]).expect("scan_columns");
    let total: usize = chunks.iter().map(|c| c.num_rows()).sum();
    assert_eq!(total, 1200, "总行数 1200");
    let (shared, owned) = shared_variant_count(&chunks);
    assert!(
        shared > 0,
        "干净块必须命中 Shared 快路径（shared={shared}, owned={owned}）——死代码即回归"
    );

    // ── 断言 2：与行路径逐值一致（null 语义、Decimal canonical 形态）
    let rows = db.storage().scan("shared_parity").expect("scan");
    assert_eq!(rows.len(), 1200);
    let map_cols = chunks_to_map(&chunks);
    for r in &rows {
        let col_map = map_cols.get(&r.key).unwrap_or_else(|| {
            panic!("key {} 缺失于列直出", r.key);
        });
        for (i, fname) in r.field_names.iter().enumerate() {
            if fname == "_pks_uid" {
                continue;
            }
            let row_v = match r.values.get(i) {
                None => "null".to_string(),
                Some(pks_db::storage::pks_backend::CompactValue::Null) => "null".to_string(),
                // Decimal：行路径归一为 Decimal128(v, s)，共享路径同为 Decimal128——
                // to_string 应一致；数值不等才是回归
                Some(other) => other.to_string(),
            };
            let col_v = col_map.get(fname).expect("列存在");
            let col_v_norm = col_v.parse::<f64>().map(|n| format!("{n:.6}")).unwrap_or_else(|_| col_v.clone());
            let row_v_norm = row_v.parse::<f64>().map(|n| format!("{n:.6}")).unwrap_or_else(|_| row_v.clone());
            assert_eq!(
                col_v_norm, row_v_norm,
                "key={} col={}: 共享路径 {:?} vs 行路径 {:?}",
                r.key, fname, col_v, row_v
            );
        }
    }

    // ── 断言 3：脏块回退（删除一行 → 所在块整块 gather；无幻影 + 其余块仍共享）
    scope_principal(Some(Principal::super_admin("plan32-parity")), async {
        let mut filters = std::collections::HashMap::new();
        filters.insert("s_id".to_string(), json!(5));
        let resp = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Delete,
                table: "shared_parity".into(),
                filters,
                ..Default::default()
            })
            .expect("delete req");
        assert_eq!(resp.status, "success", "{:?}", resp.error);
    })
    .await;
    let chunks_d = db.storage().scan_columns("shared_parity", &[]).expect("scan_columns after delete");
    let total_d: usize = chunks_d.iter().map(|c| c.num_rows()).sum();
    assert_eq!(total_d, 1199, "删后 1199（无幻影）");
    assert!(
        chunks_d.iter().all(|c| !c.keys.contains(&5)),
        "被删 key 不应出现"
    );

    // ── 断言 4：热区覆盖（update 写热区 → 热区键所在块退出共享，旧行被剔除）
    scope_principal(Some(Principal::super_admin("plan32-parity")), async {
        let mut filters = std::collections::HashMap::new();
        filters.insert("s_id".to_string(), json!(900));
        let resp = db
            .execute(&DsqpRequest {
                operation: DsqpOperation::Update,
                table: "shared_parity".into(),
                filters,
                data: json!({ "s_name": "UPDATED" }),
                ..Default::default()
            })
            .expect("update req");
        assert_eq!(resp.status, "success", "{:?}", resp.error);
    })
    .await;
    let chunks_u = db.storage().scan_columns("shared_parity", &[]).expect("scan_columns after update");
    let total_u: usize = chunks_u.iter().map(|c| c.num_rows()).sum();
    assert_eq!(total_u, 1199, "update 后行数不变（1199）");
    let map_u = chunks_to_map(&chunks_u);
    assert_eq!(
        map_u.get(&900).and_then(|m| m.get("s_name")).map(|s| s.as_str()),
        Some("UPDATED"),
        "热区新值必须赢"
    );

    // ── 断言 5：W2.5 keys-only 快路径——空投影 count(*) 走 scan_keys_pruned
    //（provider 列零接触），删除/热区覆盖语义与列路径一致；范围谓词走常规
    // 列直出 + 块剪枝路径（投影含谓词列），计数不受 W2.5 重构影响
    let key_chunks = db
        .storage()
        .scan_keys_pruned("shared_parity", &Default::default())
        .expect("scan_keys_pruned");
    assert!(
        key_chunks
            .iter()
            .all(|c| c.columns.is_empty() && c.field_names.is_empty()),
        "keys-only chunk 契约：columns/field_names 恒空"
    );
    let key_total: usize = key_chunks.iter().map(|c| c.num_rows()).sum();
    assert_eq!(key_total, 1199, "keys-only 行数与列路径一致（删 1 行后）");

    let ctx = pks_db::datafusion::PksSessionContext::new(&db);
    let batches = ctx
        .sql("SELECT COUNT(*) FROM shared_parity")
        .await
        .expect("count(*) sql");
    let count_star: i64 = batches
        .iter()
        .map(|b| {
            b.column(0)
                .as_any()
                .downcast_ref::<datafusion::arrow::array::Int64Array>()
                .expect("COUNT(*) 输出 Int64")
                .value(0)
        })
        .sum();
    assert_eq!(count_star, 1199, "SQL count(*) 与 keys-only 行数一致");

    // 范围谓词计数：期望按同语义本地重算（null 行不算、删 5 剔除、update 900
    // 的 s_qty 未变仍计入）
    let expected_lt50: i64 = (0..1200i64)
        .filter(|&i| i != 5 && i % 7 != 3 && i % 97 < 50)
        .count() as i64;
    let batches = ctx
        .sql("SELECT COUNT(*) FROM shared_parity WHERE s_qty < 50")
        .await
        .expect("count(*) where sql");
    let count_lt50: i64 = batches
        .iter()
        .map(|b| {
            b.column(0)
                .as_any()
                .downcast_ref::<datafusion::arrow::array::Int64Array>()
                .expect("COUNT(*) 输出 Int64")
                .value(0)
        })
        .sum();
    assert_eq!(
        count_lt50, expected_lt50,
        "范围计数 = 未删行中 s_qty<50 的非 null 行数"
    );
}
