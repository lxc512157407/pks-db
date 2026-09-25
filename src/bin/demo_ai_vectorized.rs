// ─────────────────────────────────────────────────────────────────────────────
// PKS-DB AI 原生查询优化器 + 向量化执行演示
//
// 展示两个 Phase 3 创新点：
//   1. 列存向量化执行 — ColumnarTable scan/aggregate/filter
//   2. AI 原生图检索增强生成（Graph RAG）— 实体抽取 + 批量语义搜索
//
// 无需外部模型服务，所有计算本地完成：
//   - 列存：ColumnarManager + ColumnarTable 原生 API
//   - 向量：HNSW 索引 + SIMD 距离计算（vector-search feature）
//   - 图：GraphRagExecutor 社区检测 + 批量搜索
//
// 运行方式：
//   cargo run --bin demo_ai_vectorized --features "ai-native vector-search"
// ─────────────────────────────────────────────────────────────────────────────

use std::collections::HashMap;
use std::sync::Arc;

use pks_db::executor::DsqpExecutor;
use pks_db::protocol::{DsqpOperation, DsqpRequest, DsqpResponse};
use pks_db::storage::BitcaskBackend;
use pks_db::storage::columnar_store::{
    Aggregation, ColumnDef, ColumnType, ColumnValue, ColumnarManager, ColumnarSchema,
};
use serde_json::json;

// ── 工具函数 ────────────────────────────────────────────────────────────────

fn section(title: &str) {
    println!("\n╔═══════════════════════════════════════════════════════════════╗");
    println!("║  {:<63}║", title);
    println!("╚═══════════════════════════════════════════════════════════════╝");
}

fn print_response(label: &str, resp: &DsqpResponse) {
    println!(
        "\n   📨 {}: status={} total={}",
        label,
        resp.status,
        resp.total.unwrap_or_default()
    );
    for (i, row) in resp.data.iter().take(3).enumerate() {
        println!("      row[{}]: {:?}", i, row);
    }
    if resp.data.len() > 3 {
        println!("      ... ({} rows total)", resp.data.len());
    }
}

// ── 阶段 1：列存向量化执行 ──────────────────────────────────────────────────

fn phase_columnar_vectorized() {
    section("阶段 1：列存向量化执行（Columnar Scan/Aggregate/Filter）");

    // 1. 构造列存表
    let schema = ColumnarSchema {
        table_name: "sales".into(),
        columns: vec![
            ColumnDef {
                name: "product".into(),
                col_type: ColumnType::Str,
                nullable: false,
                dim: None,
            },
            ColumnDef {
                name: "quantity".into(),
                col_type: ColumnType::I64,
                nullable: false,
                dim: None,
            },
            ColumnDef {
                name: "price".into(),
                col_type: ColumnType::F64,
                nullable: false,
                dim: None,
            },
        ],
    };

    let mut manager = ColumnarManager::new();
    let table = manager.create_table(schema);
    println!("   ✅ 列存表 sales 创建完成，列: product/quantity/price");

    // 2. 批量插入（向量化加载）
    let rows: Vec<HashMap<String, ColumnValue>> = vec![{
        let mut row = HashMap::new();
        row.insert("product".into(), ColumnValue::Str("laptop".into()));
        row.insert("quantity".into(), ColumnValue::I64(5));
        row.insert("price".into(), ColumnValue::F64(5999.0));
        row
    }];
    let mut row2 = HashMap::new();
    row2.insert("product".into(), ColumnValue::Str("mouse".into()));
    row2.insert("quantity".into(), ColumnValue::I64(50));
    row2.insert("price".into(), ColumnValue::F64(99.0));
    let mut row3 = HashMap::new();
    row3.insert("product".into(), ColumnValue::Str("keyboard".into()));
    row3.insert("quantity".into(), ColumnValue::I64(30));
    row3.insert("price".into(), ColumnValue::F64(299.0));
    let mut row4 = HashMap::new();
    row4.insert("product".into(), ColumnValue::Str("monitor".into()));
    row4.insert("quantity".into(), ColumnValue::I64(10));
    row4.insert("price".into(), ColumnValue::F64(1999.0));
    let mut row5 = HashMap::new();
    row5.insert("product".into(), ColumnValue::Str("headset".into()));
    row5.insert("quantity".into(), ColumnValue::I64(25));
    row5.insert("price".into(), ColumnValue::F64(399.0));

    // rows 由上方单行 vec 构造，next() 必有值；防御性 first() 兜底
    let first_row = rows.into_iter().next().unwrap_or_default();
    let all_rows = vec![first_row, row2, row3, row4, row5];
    table.insert_batch(all_rows);
    println!("   ✅ 批量插入 5 行数据");

    // 3. 列存扫描（只读 product 列，零解压缩）
    let products: Vec<ColumnValue> = table.scan_column("product");
    println!("\n   🔍 列存扫描 product ({} 行):", products.len());
    for (i, p) in products.iter().enumerate() {
        println!("      row[{}] = {:?}", i, p);
    }

    // 4. 列存聚合（SUM quantity / AVG price）
    let total_qty = table.aggregate("quantity", &Aggregation::Sum);
    let avg_price = table.aggregate("price", &Aggregation::Avg);
    println!("\n   📊 列存聚合:");
    println!("      SUM(quantity) = {:?}", total_qty);
    println!("      AVG(price)    = {:?}", avg_price);

    // 5. 列存过滤（quantity >= 30）
    let quantities: Vec<ColumnValue> = table.scan_column("quantity");
    let mut filtered: Vec<String> = Vec::new();
    let product_iter = table.scan_column("product");
    for (prod, qty) in product_iter.iter().zip(quantities.iter()) {
        if let (ColumnValue::Str(p), ColumnValue::I64(q)) = (prod, qty)
            && *q >= 30
        {
            filtered.push(format!("{} (qty={})", p, q));
        }
    }
    println!("\n   🔬 过滤 quantity >= 30:");
    for f in &filtered {
        println!("      ✅ {}", f);
    }

    // 6. 通过 DsqpExecutor 执行列存操作（展示协议集成）
    let storage = Arc::new(BitcaskBackend::open_memory().expect("内存后端创建失败"));
    let executor = DsqpExecutor::new(storage);

    // ColumnarCreate
    let create_req = DsqpRequest {
        operation: DsqpOperation::ColumnarCreate,
        table: "sales2".into(),
        data: serde_json::json!({
            "columns": [
                {"name": "product", "type": "string"},
                {"name": "quantity", "type": "int64"},
                {"name": "price", "type": "float64"},
            ]
        }),
        ..Default::default()
    };
    let create_resp = executor
        .execute_columnar_create(&create_req)
        .expect("columnar_create 失败");
    print_response("ColumnarCreate", &create_resp);

    // ColumnarScan
    let scan_req = DsqpRequest {
        operation: DsqpOperation::ColumnarScan,
        table: "sales2".into(),
        column: Some("product".into()),
        ..Default::default()
    };
    let scan_resp = executor
        .execute_columnar_scan(&scan_req)
        .expect("columnar_scan 失败");
    print_response("ColumnarScan", &scan_resp);
}

// ── 阶段 2：AI 原生 Graph RAG 批量语义搜索 ─────────────────────────────────

fn phase_graph_rag() {
    section("阶段 2：AI 原生 Graph RAG 批量语义搜索");

    let storage = Arc::new(BitcaskBackend::open_memory().expect("内存后端创建失败"));
    let executor = DsqpExecutor::new(storage);

    // 1. 插入图数据（实体 + 关系）
    let docs: Vec<(u64, &str)> = vec![
        (1, "PKS-DB is a pure Rust multi-form database"),
        (2, "Raft consensus provides strong consistency"),
        (
            3,
            "SM2/SM3/SM4/SM9 are Chinese national cryptography standards",
        ),
        (4, "Columnar storage enables vectorized query execution"),
        (
            5,
            "PksHook plugin architecture allows cross-cutting concerns",
        ),
        (
            6,
            "Vulkan Compute Shaders accelerate vector similarity search",
        ),
    ];

    for (doc_id, text) in &docs {
        let insert_req = DsqpRequest {
            operation: DsqpOperation::GraphRagInsert,
            table: "knowledge".into(),
            data: serde_json::json!({
                "doc_id": doc_id,
                "text": text,
            }),
            ..Default::default()
        };
        let insert_resp = executor
            .execute_graph_rag_insert(&insert_req)
            .expect("graph_rag_insert 失败");
        println!(
            "   ✅ 插入 doc_id={}: entities={}",
            doc_id,
            insert_resp
                .data
                .first()
                .and_then(|d| d.get("entity_count"))
                .unwrap_or(&json!(0))
        );
    }

    // 2. 批量语义搜索（模拟 3 个并发查询）
    let queries = vec![
        "database consistency algorithm",
        "Chinese cryptography standards",
        "GPU vector search acceleration",
    ];

    let batch_req = DsqpRequest {
        operation: DsqpOperation::GraphRagBatchSearch,
        table: "knowledge".into(),
        data: serde_json::json!({
            "queries": queries,
            "top_k": 2,
        }),
        ..Default::default()
    };
    let batch_resp = executor
        .execute_graph_rag_batch_search(&batch_req)
        .expect("batch_search 失败");
    println!(
        "\n   🔍 Graph RAG 批量语义搜索 ({} queries):",
        queries.len()
    );
    if let Some(batch_results) = batch_resp
        .data
        .first()
        .and_then(|d| d.get("batch_results"))
        .and_then(|v| v.as_array())
    {
        for (i, result) in batch_results.iter().enumerate() {
            println!("      query[{}]: {:?}", i, result);
        }
    }

    // 3. 社区摘要（展示图拓扑压缩）
    let community_req = DsqpRequest {
        operation: DsqpOperation::GraphRagCommunities,
        table: "knowledge".into(),
        ..Default::default()
    };
    let community_resp = executor
        .execute_graph_rag_communities(&community_req)
        .expect("communities 失败");
    println!("\n   🏘️  图社区摘要:");
    for (i, comm) in community_resp.data.iter().take(3).enumerate() {
        println!("      community[{}]: {:?}", i, comm);
    }
}

// ── 主流程 ───────────────────────────────────────────────────────────────────

fn main() {
    println!("╔═══════════════════════════════════════════════════════════════╗");
    println!("║  PKS-DB AI 原生查询优化器 + 向量化执行演示                  ║");
    println!("║  列存向量化 + Graph RAG 批量语义搜索                        ║");
    println!("╚═══════════════════════════════════════════════════════════════╝");

    phase_columnar_vectorized();
    phase_graph_rag();

    println!("\n═══════════════════════════════════════════════════════════════");
    println!("🎯 AI 原生查询优化器 + 向量化执行演示完成");
    println!();
    println!("   关键 takeaways：");
    println!("   1. 列存存储（ColumnarTable）支持 scan/aggregate/filter");
    println!("   2. 向量化执行：按列读取，零 row-materialization 开销");
    println!("   3. Graph RAG：实体嵌入 + 社区检测 + 批量语义搜索");
    println!("   4. DsqpExecutor 原生集成 Columnar/GraphRAG 操作");
    println!();
    println!("   对标竞品：");
    println!("   - PostgreSQL: 仅行存，列存需 Citus 插件");
    println!("   - ClickHouse: 列存强大，但无原生向量/GML");
    println!("   - MongoDB: 无列存，向量搜索需 Atlas Vector Search");
    println!("   - PKS-DB:      列存 + 向量 + 图 RAG 一套内核");
}
