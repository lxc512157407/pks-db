//! DSQP 原生查询基线（BATCH-15 十四期）：SF=10 数据上跑 PaxQuery 形态的
//! TPC-H Q1/Q6/Q12/Q14（单表谓词聚合），与 SQL 线（DataFusion 适配层）同题对比——
//! "存储原生执行 vs SQL+适配层"的直接证据。
//!
//! 运行：`cargo run --release --example dsqp_pax_baseline`
//! 数据：benches/tpch_data/10（须先由 tpch_bench 物化，指纹命中即复用）
//!
//! 形态映射声明（PaxQuery 本批能力面，见 pax_query.rs gap 清单）：
//! - Q1：shipdate ≤ 界 + returnflag/linestatus 双列 GROUP BY + 6 聚合
//!   （Q1 原文 disc_price/charge 是表达式聚合，本批聚合只支持裸列，跳过）
//! - Q6：shipdate/discount/quantity 三谓词 + sum(extendedprice)
//! - Q12：shipmode 单值谓词（无 $in/OR，取 MAIL 臂）+ receiptdate 范围 +
//!   group by shipmode count（原文 commitdate < receiptdate 列间比较、
//!   case-when 高低优先级计数不可表达，跳过）
//! - Q14：shipdate 年窗 + sum/avg（原文 promo 判定需 join part 表，
//!   本批无 join——取 lineitem 单表残形）

use serde_json::{json, Value};
use std::time::Instant;

/// civil 日期 → 1970-01-01 纪元天数（Howard Hinnant days_from_civil，
/// 与 Date32 编码同构）。PaxQuery 谓词对 Date 列（chunk 内 SharedI64 天数）
/// 传数值天数。
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

fn iso(s: &str) -> i64 {
    // "1995-01-01" → 天数
    let parts: Vec<i64> = s.split('-').map(|x| x.parse().unwrap()).collect();
    days_from_civil(parts[0], parts[1] as u32, parts[2] as u32)
}

struct Case {
    label: &'static str,
    req: Value,
}

fn cases() -> Vec<Case> {
    let q1 = json!({
        "operation": "pax_query",
        "table": "lineitem",
        "fields": {"lineitem": [
            "l_shipdate", "l_returnflag", "l_linestatus",
            "l_quantity", "l_extendedprice", "l_discount"
        ]},
        "filters": {"l_shipdate": {"$lte": iso("1998-09-02")}},
        "aggregate": {
            "group_by": ["l_returnflag", "l_linestatus"],
            "aggregates": [
                {"function": "count", "alias": "count_order"},
                {"function": "sum", "field": "l_quantity", "alias": "sum_qty"},
                {"function": "sum", "field": "l_extendedprice", "alias": "sum_base_price"},
                {"function": "avg", "field": "l_quantity", "alias": "avg_qty"},
                {"function": "avg", "field": "l_extendedprice", "alias": "avg_price"},
                {"function": "avg", "field": "l_discount", "alias": "avg_disc"}
            ]
        }
    });
    let q6 = json!({
        "operation": "pax_query",
        "table": "lineitem",
        "fields": {"lineitem": [
            "l_shipdate", "l_discount", "l_quantity", "l_extendedprice"
        ]},
        "filters": {
            "l_shipdate": {"$gte": iso("1995-01-01"), "$lt": iso("1997-01-01")},
            "l_discount": {"$gte": 0.02, "$lte": 0.04},
            "l_quantity": {"$lt": 24}
        },
        "aggregate": {
            "aggregates": [{"function": "sum", "field": "l_extendedprice", "alias": "revenue"}]
        }
    });
    let q12 = json!({
        "operation": "pax_query",
        "table": "lineitem",
        "fields": {"lineitem": ["l_shipmode", "l_receiptdate"]},
        "filters": {
            "l_shipmode": "MAIL",
            "l_receiptdate": {"$gte": iso("1994-01-01"), "$lt": iso("1995-01-01")}
        },
        "aggregate": {
            "group_by": ["l_shipmode"],
            "aggregates": [{"function": "count", "alias": "high_line_count_arm"}]
        }
    });
    let q14 = json!({
        "operation": "pax_query",
        "table": "lineitem",
        "fields": {"lineitem": ["l_shipdate", "l_extendedprice"]},
        "filters": {
            "l_shipdate": {"$gte": iso("1995-01-01"), "$lte": iso("1996-12-31")}
        },
        "aggregate": {
            "aggregates": [
                {"function": "sum", "field": "l_extendedprice", "alias": "sum_ext_price"},
                {"function": "avg", "field": "l_extendedprice", "alias": "avg_ext_price"},
                {"function": "count", "alias": "n"}
            ]
        }
    });
    // 二十六期：投影扫描 case（行式装箱税的真实战场——大结果集出口；
    // 协议 limit 上限 1 万行（CapacityExceeded 硬门），税量：1 万行 HashMap 装箱）
    let proj = json!({
        "operation": "pax_query",
        "table": "lineitem",
        "fields": {"lineitem": [
            "l_orderkey", "l_quantity", "l_extendedprice", "l_shipdate"
        ]},
        "filters": {"l_shipdate": {"$lte": iso("1998-09-02")}},
        "pagination": {"limit": 10000, "offset": 0}
    });
    vec![
        Case { label: "Q1(形态)", req: q1 },
        Case { label: "Q6(全语义)", req: q6 },
        Case { label: "Q12(单臂残形)", req: q12 },
        Case { label: "Q14(单表残形)", req: q14 },
        Case { label: "PROJ(投影1万)", req: proj },
    ]
}

fn main() {
    // 二十期：TPCH_DATA 指数据桶（默认随机桶 10；TPCH_CLUSTER 数据集物化在 10c）
    let dir_buf = std::env::var("TPCH_DATA").unwrap_or_else(|_| "benches/tpch_data/10".into());
    let dir = std::path::Path::new(&dir_buf);
    if !dir.exists() {
        eprintln!("数据集不存在：{}（先跑 tpch_bench 物化）", dir.display());
        std::process::exit(1);
    }
    println!("═════════════════════════════════════════════════════════");
    println!("  DSQP 原生查询基线（PaxQuery 直打 ChunkColumn，零 Arrow/DF）");
    println!("  数据：SF=10（等效规范 SF=0.1，600 万行 lineitem）");
    println!("═════════════════════════════════════════════════════════\n");

    let t0 = Instant::now();
    let db = pks_db::engine::PksDb::open_path_lazy(dir).expect("open dataset db (lazy)");
    println!("▶ 数据集打开：{:.1}s\n", t0.elapsed().as_secs_f64());

    // PaxQuery 走 authorize 闸门（匿名上下文被拦）——与 dsqp_e2e_bench 同款
    // super_admin scope 包裹
    let admin = pks_db::auth::Principal::super_admin("bench-admin");
    let exec = |req: &pks_db::protocol::DsqpRequest| {
        pks_db::auth::principal_context::scope_with_auth_sync(Some(admin.clone()), None, || {
            db.execute(req)
        })
        .expect("execute pax_query")
    };

    let warmup: usize = std::env::var("DSQP_WARMUP")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let rounds = std::env::var("DSQP_ROUNDS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);

    println!("┌────────────────┬──────────┬────────┬──────────────────────────────┐");
    println!("│ 查询           │ 中位(ms) │ 行数   │ 校验值（首行摘要）            │");
    println!("├────────────────┼──────────┼────────┼──────────────────────────────┤");

    for c in cases() {
        let req: pks_db::protocol::DsqpRequest =
            serde_json::from_value(c.req.clone()).expect("parse DsqpRequest");
        // 二十六期 A/B：ARROW_OUT=1 → response_format=arrow（DSQP 直拼
        // 出口 data_arrow）；行数/校验值从 Arrow IPC 解码回读——同请求
        // 双出口天然构成 json vs arrow 等价性对拍
        #[cfg(feature = "payload_formats")]
        let mut req = req;
        #[cfg(feature = "payload_formats")]
        if std::env::var("ARROW_OUT").as_deref() == Ok("1") {
            req.response_format = Some("arrow".into());
        }

        // warmup（值校验取 warmup 轮结果——计时轮不取值防 IO/alloc 干扰）
        let resp = exec(&req);
        if resp.status != "success" {
            eprintln!("{} 失败：{:?}", c.label, resp.error);
            std::process::exit(2);
        }
        #[cfg(feature = "payload_formats")]
        let (n_rows, sample) = if let Some(b64) = resp.data_arrow.as_deref() {
            decode_arrow_summary(b64)
        } else {
            json_summary(&resp)
        };
        #[cfg(not(feature = "payload_formats"))]
        let (n_rows, sample) = json_summary(&resp);

        for _ in 0..warmup.saturating_sub(1) {
            let _ = exec(&req);
        }
        let mut times: Vec<f64> = Vec::with_capacity(rounds);
        for _ in 0..rounds {
            let t = Instant::now();
            let r = exec(&req);
            times.push(t.elapsed().as_secs_f64() * 1000.0);
            debug_assert_eq!(r.total.unwrap_or(0) as usize, n_rows);
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let med = times[times.len() / 2];
        println!("│ {:<14} │ {:>8.1} │ {:>6} │ {} │", c.label, med, n_rows, sample);
        println!("│ {:<14} │ 三轮 {:?} │", "", times);
    }
    println!("└────────────────┴──────────┴────────┴──────────────────────────────┘");

    // 帧缓存/车道账本（证据链：解码量是否真降）
    let (fh, fm, fp) = pks_db::storage::pax_backend::frame_cache::frame_cache_snapshot();
    println!("\n▶ 帧缓存：hits={fh} misses={fm} puts={fp}（命中={:.0}%）", if fh + fm > 0 { fh as f64 / (fh + fm) as f64 * 100.0 } else { 0.0 });
    println!("\n{}", pks_db::storage::pax_backend::utils::v5_lane_decode_dump());
}

/// json 出口摘要（原 warmup 校验逻辑抽出复用）
fn json_summary(resp: &pks_db::protocol::DsqpResponse) -> (usize, String) {
    let n_rows = resp.data.len();
    let sample = resp
        .data
        .first()
        .map(|row| {
            let mut kv: Vec<String> = row
                .iter()
                .map(|(k, v)| format!("{k}={}", trim_num(v)))
                .collect();
            kv.sort();
            format!("{} …", kv.join(", "))
        })
        .unwrap_or_else(|| "(空)".into());
    (n_rows, sample)
}

/// arrow 出口摘要：base64(Arrow IPC) → 行数 + 首行摘要（与 json_summary
/// 同构——校验值逐字可比 = 双出口等价性对拍）
#[cfg(feature = "payload_formats")]
fn decode_arrow_summary(b64: &str) -> (usize, String) {
    use arrow_array::Array;
    use arrow_array::RecordBatch;
    use arrow_array::cast::AsArray;
    use arrow_ipc::reader::StreamReader;
    use base64::Engine;

    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .expect("data_arrow base64");
    let reader = StreamReader::try_new(std::io::Cursor::new(bytes), None).expect("ipc stream");
    let batches: Vec<RecordBatch> = reader.map(|r| r.expect("ipc batch")).collect();
    let n: usize = batches.iter().map(|b| b.num_rows()).sum();
    let first = batches.iter().find(|b| b.num_rows() > 0);
    let sample = first
        .map(|b| {
            let schema = b.schema();
            let mut kv: Vec<String> = Vec::with_capacity(schema.fields().len());
            for (i, f) in schema.fields().iter().enumerate() {
                let col = b.column(i);
                let null0 = col.is_null(0);
                let v: Value = match col.data_type() {
                    arrow_schema::DataType::Int64 => {
                        if null0 {
                            Value::Null
                        } else {
                            json!(col.as_primitive::<arrow_array::types::Int64Type>().value(0))
                        }
                    }
                    arrow_schema::DataType::Float64 => {
                        if null0 {
                            Value::Null
                        } else {
                            json!(col.as_primitive::<arrow_array::types::Float64Type>().value(0))
                        }
                    }
                    arrow_schema::DataType::Boolean => {
                        if null0 {
                            Value::Null
                        } else {
                            json!(col.as_boolean().value(0))
                        }
                    }
                    arrow_schema::DataType::Utf8 => {
                        if null0 {
                            Value::Null
                        } else {
                            let s: &str = col
                                .as_any()
                                .downcast_ref::<arrow_array::StringArray>()
                                .expect("utf8")
                                .value(0);
                            json!(s)
                        }
                    }
                    _ => Value::Null,
                };
                kv.push(format!("{}={}", f.name(), trim_num(&v)));
            }
            kv.sort();
            format!("{} …", kv.join(", "))
        })
        .unwrap_or_else(|| "(空)".into());
    (n, sample)
}

fn trim_num(v: &Value) -> String {
    match v {
        Value::Number(x) => format!("{:.4}", x.as_f64().unwrap_or(0.0)),
        other => other.to_string(),
    }
}
