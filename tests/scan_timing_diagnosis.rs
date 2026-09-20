//! TPC-H Q1 分层计时诊断：定位 600K 行扫描的耗时分布。
//!
//! 三层分别计时（同一份 PAX 内存数据）：
//! 1. `scan_columns`（typed gather，存储层）
//! 2. `columnar_chunk_to_record_batch`（Arrow 构建，适配层）
//! 3. DataFusion 全 SQL（端到端，含计划构建 + 执行）
//!
//! 对比裸地板（同数据直喂 MemTable ≈10ms）即可量化"适配层税"在
//! 存储层与转换层之间如何分布。
#![cfg(feature = "sql-full")]

use pks_db::PksDb;
use pks_db::auth::{scope_principal, Principal};
use pks_db::datafusion::PksSessionContext;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use pks_db::storage::pks_backend::StorageBackend;
use serde_json::json;
use std::time::Instant;

fn lineitem_entity() -> EntityDef {
    EntityDef {
        table_name: "lineitem".into(),
        cluster_by: None,
        fields: vec![
            FieldDef { name: "l_orderkey".into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: "l_quantity".into(), field_type: FieldType::I64, nullable: true, ..Default::default() },
            FieldDef { name: "l_extendedprice".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, nullable: true, ..Default::default() },
            FieldDef { name: "l_discount".into(), field_type: FieldType::Decimal { precision: 15, scale: 2 }, nullable: true, ..Default::default() },
            FieldDef { name: "l_returnflag".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
            FieldDef { name: "l_linestatus".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
            FieldDef { name: "l_shipdate".into(), field_type: FieldType::String, nullable: true, ..Default::default() },
        ],
        ..Default::default()
    }
}

#[tokio::test]
async fn q1_layered_timing() {
    // 1. 建 PAX 内存库（with_engine("pax")——open_memory 默认 bitcask 是行存回退）
    let db = pks_db::engine::PksDbBuilder::memory()
        .with_engine("pax")
        .build()
        .expect("build");
    let entity = lineitem_entity();
    let field_names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
    db.create_table(entity.clone()).expect("create");

    // 2. 写 60 万行（DSQP executor 路径，与 bench 一致）
    let admin = Principal::super_admin("timing-diag");
    scope_principal(Some(admin), async {
        const N: i64 = 600_000;
        let t0 = Instant::now();
        for chunk_start in (0..N).step_by(1000) {
            let mut rows = Vec::with_capacity(1000);
            for i in chunk_start..chunk_start + 1000 {
                let flag = if i % 3 == 0 { "A" } else if i % 3 == 1 { "N" } else { "R" };
                rows.push(json!({
                    "l_orderkey": i, "l_quantity": (i % 50) + 1,
                    "l_extendedprice": format!("{:.2}", (i % 10000) as f64 + 0.5),
                    "l_discount": "0.05",
                    "l_returnflag": flag, "l_linestatus": "F",
                    "l_shipdate": format!("19{:02}-{:02}-{:02}", 90 + (i % 8), (i % 12) + 1, (i % 28) + 1),
                }));
            }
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
        println!("写入 {} 行: {:?}（含旋转）", N, t0.elapsed());

        let storage = db.storage();

        // 3. 计时层 1：scan_columns（typed gather）+ 行数对账（定位 71K 差异）
        let t1 = Instant::now();
        let chunks = storage.scan_columns("lineitem", &field_names).expect("scan_columns");
        let scan_ms = t1.elapsed().as_millis();
        let total_rows: usize = chunks.iter().map(|c| c.num_rows()).sum();
        let row_path = storage.scan("lineitem").expect("scan");
        let cnt = storage.count("lineitem").unwrap_or(0);
        println!(
            "层1 scan_columns: {}ms（{} chunks, {} 行）| 行路径 scan: {} 行 | count: {} | 差: {}",
            scan_ms, chunks.len(), total_rows, row_path.len(), cnt,
            row_path.len() as i64 - total_rows as i64
        );

        // 4. 计时层 2：Arrow 转换
        let t2 = Instant::now();
        let mut batches = Vec::new();
        for ch in &chunks {
            let b = pks_db::datafusion::arrow_conv::columnar_chunk_to_record_batch(ch, &entity.fields)
                .expect("to_batch");
            batches.push(b);
        }
        let conv_ms = t2.elapsed().as_millis();
        println!("层2 columnar→Arrow: {}ms（{} batches）", conv_ms, batches.len());
        drop(batches);

        // 5. 端到端 SQL（Q1）——含"等待 _pks_uid 异步回填完成"的对照：
        // 回填任务（spawn_blocking）持续抢 PaxTable 写锁，与 scan 读锁互相阻塞。
        // 先跑一次取"回填进行中"的数字，再等回填稳定后取"干净"数字，对比 bench 差异来源。
        let sql = "SELECT l_returnflag, l_linestatus, SUM(l_quantity), SUM(l_extendedprice), COUNT(*) \
                   FROM lineitem WHERE l_shipdate <= '1998-09-02' \
                   GROUP BY l_returnflag, l_linestatus ORDER BY l_returnflag, l_linestatus";
        let ctx = PksSessionContext::new(&db);
        // 预热一次（首次含 catalog 注册等一次性开销）
        let _ = ctx.sql(sql).await.expect("warmup sql");
        let t3 = Instant::now();
        let out = ctx.sql(sql).await.expect("sql");
        let sql_ms = t3.elapsed().as_millis();
        println!("层3 端到端 SQL（Q1, 回填进行中）: {}ms（{} 结果批）", sql_ms, out.len());

        // 等 _pks_uid 回填队列排空（60 万行的后台回填）
        tokio::time::sleep(std::time::Duration::from_secs(15)).await;
        let t4 = Instant::now();
        let out2 = ctx.sql(sql).await.expect("sql after backfill");
        let sql_ms2 = t4.elapsed().as_millis();
        println!("层3 端到端 SQL（Q1, 回填稳定后）: {}ms（{} 结果批）", sql_ms2, out2.len());
        assert_eq!(out.len(), out2.len(), "两次查询结果批数应一致");

        println!(
            "\n=== 耗时分布：存储 {}ms + 转换 {}ms = {}ms（端到端 {}ms→稳定 {}ms，差值含 DF 执行/计划/回填争抢）===",
            scan_ms, conv_ms, scan_ms + conv_ms, sql_ms, sql_ms2
        );
    })
    .await;
}
