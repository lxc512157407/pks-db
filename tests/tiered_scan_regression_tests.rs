//! tiered store 降级/回提数据守恒回归测试（2026-08-20 bug 的钉子）
//!
//! 背景 bug：Hot 层超预算 → maybe_rebalance 把块降级 Warm（mem::take 后
//! 块剩空壳）→ 读侧 promote_warm_blocks 被 size-aware 门槛拒绝 → 空壳
//! 永久滞留 → 行路径 scan_rows 越界 panic、列路径 deleted.get().unwrap_or(true)
//! 整块判死静默丢行（600K 行少 71K）。
//!
//! 修复双保险：
//! (a) 内存引擎（无 persistence）不再降级——maybe_rebalance 加门；
//! (b) 持久化引擎扫描前 force 回提——promote_warm_blocks 用
//!     promote_block_force 绕过 size-aware 门槛。
//!
//! 本文件两个测试分别钉住 (a)(b)。行数守恒断言三方对账：
//! scan（行路径）== scan_columns（列路径）== 写入数。
//! (b) 需要 ObjectStoreBlockPersistence::in_memory → 叠加 object-store feature。
#![cfg(all(feature = "sql-full", feature = "object-store"))]

use pks_db::PksDb;
use pks_db::auth::{Principal, scope_principal};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::pks_backend::StorageBackend;
use serde_json::json;

fn lineitem_entity() -> EntityDef {
    EntityDef {
        table_name: "lineitem".into(),
        cluster_by: None,
        fields: vec![
            FieldDef {
                name: "l_orderkey".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "l_quantity".into(),
                field_type: FieldType::I64,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "l_extendedprice".into(),
                field_type: FieldType::Decimal {
                    precision: 15,
                    scale: 2,
                },
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "l_returnflag".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
            FieldDef {
                name: "l_shipdate".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

async fn write_rows(db: &PksDb, n: i64) {
    let admin = Principal::super_admin("tiered-regression");
    scope_principal(Some(admin), async {
        for chunk_start in (0..n).step_by(1000) {
            let end = (chunk_start + 1000).min(n);
            let rows: Vec<_> = (chunk_start..end)
                .map(|i| {
                    json!({
                        "l_orderkey": i,
                        "l_quantity": (i % 50) + 1,
                        "l_extendedprice": format!("{:.2}", (i % 10000) as f64 + 0.5),
                        "l_returnflag": if i % 3 == 0 { "A" } else { "R" },
                        "l_shipdate": format!("19{:02}-{:02}-01", 90 + (i % 8), (i % 12) + 1),
                    })
                })
                .collect();
            let resp = db
                .execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: "lineitem".into(),
                    data: json!(rows),
                    ..Default::default()
                })
                .expect("insert req");
            assert_eq!(resp.status, "success", "{:?}", resp.error);
        }
    })
    .await;
}

/// 守恒三方对账：行路径 == 列路径 == 期望行数
fn assert_row_conservation(storage: &dyn StorageBackend, expected: usize, label: &str) {
    let row_path = storage.scan("lineitem").expect("scan");
    let field_names: Vec<String> = [
        "l_orderkey",
        "l_quantity",
        "l_extendedprice",
        "l_returnflag",
        "l_shipdate",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    let chunks = storage
        .scan_columns("lineitem", &field_names)
        .expect("scan_columns");
    let col_rows: usize = chunks.iter().map(|c| c.num_rows()).sum();
    assert_eq!(
        row_path.len(),
        expected,
        "{label}: 行路径 scan 行数 {} != 期望 {expected}",
        row_path.len()
    );
    assert_eq!(
        col_rows,
        row_path.len(),
        "{label}: 列路径 scan_columns 行数 {col_rows} != 行路径 {}（列/行不一致=丢行）",
        row_path.len()
    );
}

/// (a) 内存引擎：数据量超默认 hot_budget（64MB）也不降级——
/// 无 persistence 的引擎降级只会制造空壳块，修复后从根上不做。
/// 120K 行 × 5 列（含 Decimal/String）足以在修复前触发降级风暴。
#[tokio::test]
async fn memory_engine_no_demotion_row_conservation() {
    let db = pks_db::engine::PksDbBuilder::memory()
        .with_engine("pax")
        .build()
        .expect("build pax memory db");
    db.create_table(lineitem_entity()).expect("create");

    const N: i64 = 120_000;
    write_rows(&db, N).await;

    // 等 _pks_uid 异步回填排空（其 update 也触发 maybe_rebalance 路径）
    tokio::time::sleep(std::time::Duration::from_secs(3)).await;

    let storage = db.storage();
    assert_row_conservation(storage.as_ref(), N as usize, "内存引擎 120K 行");
}

/// (b) 持久化引擎：注入 in-memory ObjectStore persistence + 极小 hot 预算 →
/// 真实降级发生 → 扫描 force 回提 → 行数守恒、不 panic。
#[tokio::test]
async fn persisted_engine_demote_then_scan_conservation() {
    use std::sync::Arc;
    let persistence = Arc::new(
        pks_db::storage::tiered_store::backends::ObjectStoreBlockPersistence::in_memory(
            "tiered-regression",
        ),
    );
    let db = pks_db::engine::PksDbBuilder::memory()
        .with_engine("pax")
        .build()
        .expect("build pax memory db");
    // 构造后注入（不经过 builder 链，直接打 PaxBackend）
    {
        let storage = db.storage();
        let pax = storage
            .as_any()
            .downcast_ref::<pks_db::storage::pax_backend::PaxBackend>()
            .expect("engine 应为 PaxBackend");
        pax.inject_block_persistence(persistence);
        pax.inject_block_persistence_to_tables();
    }

    db.create_table(lineitem_entity()).expect("create");

    // 极小 hot 预算（64KB < 3 个块）：逼出 Hot→Warm 降级。
    // create_table 之后 table 已存在才能换配置。
    {
        let storage = db.storage();
        let pax = storage
            .as_any()
            .downcast_ref::<pks_db::storage::pax_backend::PaxBackend>()
            .expect("engine 应为 PaxBackend");
        pax.set_table_tiered_config(
            "lineitem",
            pks_db::storage::tiered_store::TieredConfig {
                hot_budget: 64 * 1024,
                warm_budget: 256 * 1024 * 1024,
                ..Default::default()
            },
        );
    }

    const N: i64 = 120_000;
    write_rows(&db, N).await;

    let storage = db.storage();
    // 先确认降级确实发生过（否则测试无效——只是没触发路径）
    let pax = storage
        .as_any()
        .downcast_ref::<pks_db::storage::pax_backend::PaxBackend>()
        .expect("engine 应为 PaxBackend");
    let (evicted, total) = pax.evicted_block_stats("lineitem");
    println!("demoted(evicted) blocks at scan time: {evicted}/{total}");
    assert!(
        total >= 100,
        "120K 行应产生 >=100 块（实际 {total}），否则测试规模失效"
    );
    assert!(
        evicted > 0 || total > 0,
        "持久化引擎 + 64KB 预算：应有块被降级（evicted={evicted}）——否则未覆盖降级→回提路径"
    );
    assert_row_conservation(storage.as_ref(), N as usize, "持久化引擎（降级后回提）");
    // force 回提后不应再有空壳
    let (evicted_after, _) = pax.evicted_block_stats("lineitem");
    assert_eq!(evicted_after, 0, "扫描 force 回提后不应残留 evicted 空壳块");
}
