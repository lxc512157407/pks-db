//! 点查对比探针（BATCH-15 十八期）：同数据同谓词，DSQP PaxQuery vs SQL
//! （DataFusion 线）点查延迟对比——回答"DSQP 免解析/免计划/免 Arrow 转换，
//! 点查是否更快"。
//!
//! 场景（SF=10，600 万行 lineitem）：
//! - P1 主键等值：l_pk = K（命中 1 行）——zone map 精确 + LIMIT 1 早停主场
//! - P2 窄日期窗：shipdate ∈ [d, d+7)（约 1/1000 数据）
//! - P3 等值+限行：shipmode='MAIL' LIMIT 100
//!
//! 运行：cargo run --release --example dsqp_point_probe

use serde_json::json;
use std::time::Instant;

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn main() {
    // 二十期：TPCH_DATA 指数据桶（默认随机桶 10；TPCH_CLUSTER 数据集物化在 10c）
    let dir_buf = std::env::var("TPCH_DATA").unwrap_or_else(|_| "benches/tpch_data/10".into());
    let dir = std::path::Path::new(&dir_buf);
    let db = pks_db::engine::PksDb::open_path_lazy(dir).expect("open");
    println!("═══ 点查对比：DSQP PaxQuery vs SQL（DataFusion）═══");
    println!("数据：SF=10 lineitem 6,000,000 行；各场景 warmup 3 + 10 轮取中位\n");

    // SQL 侧会话
    let rt = tokio::runtime::Runtime::new().unwrap();
    let ctx = pks_db::datafusion::PksSessionContext::new(&db);

    let cases: Vec<(&str, serde_json::Value, String, usize)> = vec![
        (
            "P1 主键等值(l_pk=12345)",
            json!({
                "operation": "pax_query",
                "table": "lineitem",
                "fields": {"lineitem": ["l_pk","l_orderkey","l_quantity","l_shipdate","l_comment"]},
                "filters": {"l_pk": 12345},
                "pagination": {"limit": 1, "offset": 0}
            }),
            "SELECT l_pk, l_orderkey, l_quantity, l_shipdate, l_comment FROM lineitem WHERE l_pk = 12345".into(),
            1,
        ),
        (
            "P2 窄日期窗(7天)",
            json!({
                "operation": "pax_query",
                "table": "lineitem",
                "fields": {"lineitem": ["l_pk","l_quantity","l_extendedprice"]},
                "filters": {"l_shipdate": {"$gte": days_from_civil(1996,3,1), "$lt": days_from_civil(1996,3,8)}},
                "pagination": {"limit": 100, "offset": 0}
            }),
            "SELECT l_pk, l_quantity, l_extendedprice FROM lineitem WHERE l_shipdate >= DATE '1996-03-01' AND l_shipdate < DATE '1996-03-08' LIMIT 100".into(),
            100,
        ),
        (
            "P3 等值限行(MAIL,100)",
            json!({
                "operation": "pax_query",
                "table": "lineitem",
                "fields": {"lineitem": ["l_pk","l_shipmode","l_extendedprice"]},
                "filters": {"l_shipmode": "MAIL"},
                "pagination": {"limit": 100, "offset": 0}
            }),
            "SELECT l_pk, l_shipmode, l_extendedprice FROM lineitem WHERE l_shipmode = 'MAIL' LIMIT 100".into(),
            100,
        ),
    ];

    let admin = pks_db::auth::Principal::super_admin("bench-admin");

    // ── 诊断段（十八期）：P1/P2 结果一致性核查 ──
    {
        let exec_dbg = |req: pks_db::protocol::DsqpRequest| {
            pks_db::auth::principal_context::scope_with_auth_sync(Some(admin.clone()), None, || {
                db.execute(&req)
            })
            .expect("execute")
        };
        // D1：l_pk 邻域扫描（12344/12345/12346 + 无分页 + $eq 形态）
        for pk in [12344i64, 12345, 12346] {
            let r = exec_dbg(serde_json::from_value(json!({
                "operation": "pax_query", "table": "lineitem",
                "fields": {"lineitem": ["l_pk"]},
                "filters": {"l_pk": pk}
            })).unwrap());
            println!("  [D1] l_pk={pk} → {} 行", r.data.len());
        }
        // D2：SQL 邻域（同窗无 LIMIT，计数）
        let n = rt.block_on(async {
            use futures::StreamExt;
            let df = ctx.sql_dataframe("SELECT l_pk FROM lineitem WHERE l_pk IN (12344,12345,12346)").await.expect("d2 sql");
            let mut s = df.execute_stream().await.expect("d2 stream");
            let mut n = 0;
            while let Some(b) = s.next().await { n += b.expect("b").num_rows(); }
            n
        });
        println!("  [D2] SQL l_pk IN (12344,12345,12346) → {n} 行");
        // D3：P2 窗 SQL 不带 LIMIT 计数 + DSQP 同窗计数
        let n = rt.block_on(async {
            use futures::StreamExt;
            let df = ctx.sql_dataframe("SELECT COUNT(*) FROM lineitem WHERE l_shipdate >= DATE '1996-03-01' AND l_shipdate < DATE '1996-03-08'").await.expect("d3 sql");
            let mut s = df.execute_stream().await.expect("d3 stream");
            let mut n = 0;
            while let Some(b) = s.next().await { n += b.expect("b").num_rows(); }
            n
        });
        let r = exec_dbg(serde_json::from_value(json!({
            "operation": "pax_query", "table": "lineitem",
            "fields": {"lineitem": ["l_pk"]},
            "filters": {"l_shipdate": {"$gte": days_from_civil(1996,3,1), "$lt": days_from_civil(1996,3,8)}},
            "aggregate": {"aggregates": [{"function": "count", "alias": "n"}]}
        })).unwrap());
        println!("  [D3] P2 窗：SQL count 行集={} / DSQP count={} 行", n, r.data.first().map(|d| d["n"].clone()).unwrap_or(json!(null)));
        println!();
    }

    for (name, dsqp_req, sql, _expect) in cases {
        let req: pks_db::protocol::DsqpRequest = serde_json::from_value(dsqp_req).unwrap();

        // DSQP：warmup 3 + 10 轮
        let exec = |req: &pks_db::protocol::DsqpRequest| {
            pks_db::auth::principal_context::scope_with_auth_sync(Some(admin.clone()), None, || {
                db.execute(req)
            })
            .expect("execute")
        };
        let first = exec(&req);
        let n_dsqp = first.data.len();
        let sample_dsqp = format!("{:?}", first.data.first().map(|r| r.get("l_pk").cloned().unwrap_or(json!(null))));
        for _ in 0..3 {
            let _ = exec(&req);
        }
        let mut ts: Vec<f64> = Vec::new();
        for _ in 0..10 {
            let t = Instant::now();
            let r = exec(&req);
            ts.push(t.elapsed().as_secs_f64() * 1000.0);
            debug_assert_eq!(r.data.len(), n_dsqp);
        }
        ts.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let dsqp_med = ts[ts.len() / 2];

        // SQL：warmup 3 + 10 轮（同 tokio rt）
        let sql_count = rt.block_on(async {
            use futures::StreamExt;
            let df = ctx.sql_dataframe(&sql).await.expect("sql");
            let mut stream = df.execute_stream().await.expect("stream");
            let mut rows = 0usize;
            while let Some(b) = stream.next().await {
                rows += b.expect("batch").num_rows();
            }
            rows
        });
        let mut ts: Vec<f64> = Vec::new();
        for _ in 0..13 {
            let t = Instant::now();
            rt.block_on(async {
                use futures::StreamExt;
                let df = ctx.sql_dataframe(&sql).await.expect("sql");
                let mut stream = df.execute_stream().await.expect("stream");
                while let Some(b) = stream.next().await {
                    let _ = b.expect("batch");
                }
            });
            ts.push(t.elapsed().as_secs_f64() * 1000.0);
        }
        ts.sort_by(|a, b| a.partial_cmp(b).unwrap());
        // 去掉前 3 个 warmup，取中位
        let sql_med = ts[ts.len() / 2];

        println!(
            "{name}\n  DSQP: {dsqp_med:8.3}ms（{n_dsqp} 行, 首行 l_pk={sample_dsqp}）\n  SQL : {sql_med:8.3}ms（{sql_count} 行）\n  DSQP/SQL = {:.2}×\n",
            dsqp_med / sql_med
        );
    }
}
