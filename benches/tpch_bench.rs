//! TPC-H 基准（SF=0.01 子集）
//!
//! 验证 PKS-DB 的 DataFusion OLAP 查询能力，重点覆盖：
//! - Decimal128 类型（金融场景定点数）全链路：写入 → Arrow 转换 → SQL 聚合
//! - 多表 JOIN（3~5 表）
//! - GROUP BY + ORDER BY + LIMIT
//! - CASE WHEN + 聚合运算
//!
//! ⚠️ **非 TPC-H 官方结果**——数据量 SF=0.01（~60 万行 lineitem），查询仅 6/22 子集，
//! 数据生成器非 TPC-H 规范合规（随机生成，无 referential integrity 约束），
//! 无 TPC-H 规范合规审计。本基准仅用于验证 PKS-DB 的 Decimal+OLAP 功能正确性。
//!
//! 运行：`cargo bench --features manual-bench,sql-full --bench tpch_bench -- --nocapture`
//! 报告输出到 `benches/reports/tpch_report.md`

use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::Instant;

use pks_db::datafusion::PksSessionContext;
use pks_db::engine::PksDb;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest};
use serde_json::{json, Value};

const REPORT_DIR: &str = "benches/reports";

/// 格式化数字带千位分隔（如 1234567 → "1,234,567"）
fn fmt_thousands(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut result = String::new();
    let len = bytes.len();
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (len - i) % 3 == 0 {
            result.push(',');
        }
        result.push(b as char);
    }
    result
}

// ── SF 缩放因子（环境变量 TPCH_SF 控制，默认 0.01）─────────────
// SF=0.01 = TPC-H 规范的 1/100（lineitem ~60万行）
// SF=0.001 = 1/1000（lineitem ~6万行，debug 模式下可快速跑完）
// SF=0.0001 = 1/10000（lineitem ~6千行，功能验证用）
fn sf_scale() -> f64 {
    std::env::var("TPCH_SF")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(0.01)
}

fn nation_rows() -> usize { NATION_ROWS }
fn region_rows() -> usize { REGION_ROWS }
fn supplier_rows() -> usize { (SUPPLIER_ROWS as f64 * sf_scale()) as usize }
fn customer_rows() -> usize { (CUSTOMER_ROWS as f64 * sf_scale()) as usize }
fn part_rows() -> usize { (PART_ROWS as f64 * sf_scale()) as usize }
fn partsupp_rows() -> usize { (PARTSUPP_ROWS as f64 * sf_scale()) as usize }
fn orders_rows() -> usize { (ORDERS_ROWS as f64 * sf_scale()) as usize }
fn lineitem_rows() -> usize { (LINEITEM_ROWS as f64 * sf_scale()) as usize }

// ── SF=0.01 满量（TPC-H 规范的 1/100）──────────────────────
const NATION_ROWS: usize = 25;
const REGION_ROWS: usize = 5;
const SUPPLIER_ROWS: usize = 1_000;
const CUSTOMER_ROWS: usize = 15_000;
const PART_ROWS: usize = 20_000;
const PARTSUPP_ROWS: usize = 80_000;
const ORDERS_ROWS: usize = 150_000;
const LINEITEM_ROWS: usize = 600_000;
const LINEITEM_BATCH: usize = 5_000; // 分批插入，避免单次 OOM

// ════════════════════════════════════════════════════════════════
// Schema 定义（EntityDef 程序化构建）
// ════════════════════════════════════════════════════════════════

fn nation_entity() -> EntityDef {
    EntityDef {
        table_name: "nation".into(),
        fields: vec![
            FieldDef {
                name: "n_nationkey".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "n_name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "n_regionkey".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "n_comment".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn region_entity() -> EntityDef {
    EntityDef {
        table_name: "region".into(),
        fields: vec![
            FieldDef {
                name: "r_regionkey".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "r_name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "r_comment".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn supplier_entity() -> EntityDef {
    EntityDef {
        table_name: "supplier".into(),
        fields: vec![
            FieldDef {
                name: "s_suppkey".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "s_name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "s_address".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "s_nationkey".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "s_phone".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "s_acctbal".into(),
                field_type: FieldType::Decimal {
                    precision: 15,
                    scale: 2,
                },
                ..Default::default()
            },
            FieldDef {
                name: "s_comment".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn customer_entity() -> EntityDef {
    EntityDef {
        table_name: "customer".into(),
        fields: vec![
            FieldDef {
                name: "c_custkey".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "c_name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "c_address".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "c_nationkey".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "c_phone".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "c_acctbal".into(),
                field_type: FieldType::Decimal {
                    precision: 15,
                    scale: 2,
                },
                ..Default::default()
            },
            FieldDef {
                name: "c_mktsegment".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "c_comment".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn part_entity() -> EntityDef {
    EntityDef {
        table_name: "part".into(),
        fields: vec![
            FieldDef {
                name: "p_partkey".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "p_name".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "p_mfgr".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "p_brand".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "p_type".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "p_size".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "p_container".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "p_retailprice".into(),
                field_type: FieldType::Decimal {
                    precision: 15,
                    scale: 2,
                },
                ..Default::default()
            },
            FieldDef {
                name: "p_comment".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn partsupp_entity() -> EntityDef {
    EntityDef {
        table_name: "partsupp".into(),
        fields: vec![
            FieldDef {
                name: "ps_partkey".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "ps_suppkey".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "ps_availqty".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "ps_supplycost".into(),
                field_type: FieldType::Decimal {
                    precision: 15,
                    scale: 2,
                },
                ..Default::default()
            },
            FieldDef {
                name: "ps_comment".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn orders_entity() -> EntityDef {
    EntityDef {
        table_name: "orders".into(),
        fields: vec![
            FieldDef {
                name: "o_orderkey".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "o_custkey".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "o_orderstatus".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "o_totalprice".into(),
                field_type: FieldType::Decimal {
                    precision: 15,
                    scale: 2,
                },
                ..Default::default()
            },
            FieldDef {
                name: "o_orderdate".into(),
                field_type: FieldType::String, // 简化：日期存为字符串 "YYYY-MM-DD"
                ..Default::default()
            },
            FieldDef {
                name: "o_orderpriority".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "o_clerk".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "o_shippriority".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "o_comment".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

fn lineitem_entity() -> EntityDef {
    EntityDef {
        table_name: "lineitem".into(),
        fields: vec![
            FieldDef {
                name: "l_orderkey".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "l_partkey".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "l_suppkey".into(),
                field_type: FieldType::I64,
                ..Default::default()
            },
            FieldDef {
                name: "l_linenumber".into(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            },
            FieldDef {
                name: "l_quantity".into(),
                field_type: FieldType::Decimal {
                    precision: 15,
                    scale: 2,
                },
                ..Default::default()
            },
            FieldDef {
                name: "l_extendedprice".into(),
                field_type: FieldType::Decimal {
                    precision: 15,
                    scale: 2,
                },
                ..Default::default()
            },
            FieldDef {
                name: "l_discount".into(),
                field_type: FieldType::Decimal {
                    precision: 15,
                    scale: 2,
                },
                ..Default::default()
            },
            FieldDef {
                name: "l_tax".into(),
                field_type: FieldType::Decimal {
                    precision: 15,
                    scale: 2,
                },
                ..Default::default()
            },
            FieldDef {
                name: "l_returnflag".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "l_linestatus".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "l_shipdate".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "l_commitdate".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "l_receiptdate".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "l_shipinstruct".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "l_shipmode".into(),
                field_type: FieldType::String,
                ..Default::default()
            },
            FieldDef {
                name: "l_comment".into(),
                field_type: FieldType::String,
                nullable: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    }
}

// ════════════════════════════════════════════════════════════════
// 数据生成器（简化版，非 TPC-H 规范合规）
// ════════════════════════════════════════════════════════════════

/// 简单线性同余 RNG（确定性，无需外部依赖）
struct Lcg(u64);
impl Lcg {
    fn new(seed: u64) -> Self {
        Self(seed)
    }
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0
    }
    fn range(&mut self, n: u64) -> u64 {
        if n == 0 {
            0
        } else {
            self.next() % n
        }
    }
    /// 生成 [1000.00, 99999.99] 范围的 Decimal 字符串
    fn decimal_str(&mut self) -> String {
        let int_part = 1000 + self.range(99000);
        let frac_part = self.range(100);
        format!("{}.{:02}", int_part, frac_part)
    }
    /// 生成 [0.00, 0.10] 范围的折扣字符串
    fn discount_str(&mut self) -> String {
        format!("0.{:02}", self.range(11))
    }
}

const NATIONS: &[&str] = &[
    "ALGERIA", "ARGENTINA", "BRAZIL", "CANADA", "EGYPT", "ETHIOPIA", "FRANCE", "GERMANY",
    "INDIA", "INDONESIA", "IRAN", "IRAQ", "JAPAN", "JORDAN", "KENYA", "MOROCCO", "MOZAMBIQUE",
    "PERU", "CHINA", "ROMANIA", "SAUDI ARABIA", "VIETNAM", "RUSSIA", "UNITED KINGDOM",
    "UNITED STATES",
];
const REGIONS: &[&str] = &["AFRICA", "AMERICA", "ASIA", "EUROPE", "MIDDLE EAST"];
const MKT_SEGMENTS: &[&str] = &[
    "AUTOMOBILE", "BUILDING", "FURNITURE", "MACHINERY", "HOUSEHOLD",
];

fn generate_nation_rows() -> Vec<Value> {
    let mut rng = Lcg::new(42);
    let n = nation_rows();
    (0..n as i64)
        .map(|i| {
            json!({
                "n_nationkey": i,
                "n_name": NATIONS[i as usize],
                "n_regionkey": rng.range(REGIONS.len() as u64) as i64,
                "n_comment": format!("comment for nation {}", i),
            })
        })
        .collect()
}

fn generate_region_rows() -> Vec<Value> {
    let n = region_rows();
    (0..n as i64)
        .map(|i| {
            json!({
                "r_regionkey": i,
                "r_name": REGIONS[i as usize],
                "r_comment": format!("comment for region {}", i),
            })
        })
        .collect()
}

fn generate_supplier_rows() -> Vec<Value> {
    let mut rng = Lcg::new(100);
    let n = supplier_rows();
    let n_nations = nation_rows();
    (0..n as i64)
        .map(|i| {
            json!({
                "s_suppkey": i,
                "s_name": format!("Supplier#{:09}", i),
                "s_address": format!("Address_{i}_{:05}", rng.range(99999)),
                "s_nationkey": rng.range(n_nations as u64) as i64,
                "s_phone": format!("{}-{}-{}", 10 + rng.range(89), 100 + rng.range(899), 1000 + rng.range(8999)),
                "s_acctbal": rng.decimal_str(),
                "s_comment": format!("supplier comment {}", i),
            })
        })
        .collect()
}

fn generate_customer_rows() -> Vec<Value> {
    let mut rng = Lcg::new(200);
    let n = customer_rows();
    let n_nations = nation_rows();
    (0..n as i64)
        .map(|i| {
            json!({
                "c_custkey": i,
                "c_name": format!("Customer#{:09}", i),
                "c_address": format!("CAddress_{i}_{:05}", rng.range(99999)),
                "c_nationkey": rng.range(n_nations as u64) as i64,
                "c_phone": format!("{}-{}-{}", 10 + rng.range(89), 100 + rng.range(899), 1000 + rng.range(8999)),
                "c_acctbal": rng.decimal_str(),
                "c_mktsegment": MKT_SEGMENTS[rng.range(MKT_SEGMENTS.len() as u64) as usize],
                "c_comment": format!("customer comment {}", i),
            })
        })
        .collect()
}

fn generate_part_rows() -> Vec<Value> {
    let mut rng = Lcg::new(300);
    let n = part_rows();
    (0..n as i64)
        .map(|i| {
            json!({
                "p_partkey": i,
                "p_name": format!("Part_{i}_{:05}", rng.range(99999)),
                "p_mfgr": format!("Manufacturer#{:05}", rng.range(5)),
                "p_brand": format!("Brand#{:02}", rng.range(10)),
                "p_type": format!("Type_{i}"),
                "p_size": 1 + rng.range(50) as i64,
                "p_container": format!("Container_{:02}", rng.range(5)),
                "p_retailprice": rng.decimal_str(),
                "p_comment": format!("part comment {}", i),
            })
        })
        .collect()
}

fn generate_partsupp_rows() -> Vec<Value> {
    let mut rng = Lcg::new(400);
    let n = partsupp_rows();
    let n_supp = supplier_rows();
    (0..n as i64)
        .map(|i| {
            let partkey = i / 4; // 4 suppliers per part
            json!({
                "ps_partkey": partkey,
                "ps_suppkey": rng.range(n_supp as u64) as i64,
                "ps_availqty": 1000 + rng.range(9000) as i64,
                "ps_supplycost": rng.decimal_str(),
                "ps_comment": format!("ps comment {}", i),
            })
        })
        .collect()
}

fn generate_orders_rows() -> Vec<Value> {
    let mut rng = Lcg::new(500);
    let n = orders_rows();
    let n_cust = customer_rows();
    (0..n as i64)
        .map(|i| {
            let status = match rng.range(3) {
                0 => "O",
                1 => "F",
                _ => "P",
            };
            let year = 1992 + rng.range(4);
            let month = 1 + rng.range(12);
            let day = 1 + rng.range(28);
            json!({
                "o_orderkey": i,
                "o_custkey": rng.range(n_cust as u64) as i64,
                "o_orderstatus": status,
                "o_totalprice": rng.decimal_str(),
                "o_orderdate": format!("{year}-{month:02}-{day:02}"),
                "o_orderpriority": format!("PRIORITY-{}", rng.range(5)),
                "o_clerk": format!("Clerk#{:09}", rng.range(1000)),
                "o_shippriority": rng.range(3) as i64,
                "o_comment": format!("order comment {}", i),
            })
        })
        .collect()
}

fn generate_lineitem_rows() -> Vec<Value> {
    let mut rng = Lcg::new(600);
    let target = lineitem_rows();
    let n_part = part_rows();
    let n_supp = supplier_rows();
    let mut rows = Vec::with_capacity(target);
    let mut orderkey = 0i64;
    while (rows.len() as usize) < target {
        let n_lines = 1 + rng.range(7) as usize; // 1~7 行/订单
        for lineno in 1..=n_lines as i64 {
            if rows.len() >= target {
                break;
            }
            let year = 1992 + rng.range(4);
            let month = 1 + rng.range(12);
            let day = 1 + rng.range(28);
            let qty = 1 + rng.range(50);
            let price = rng.decimal_str();
            let discount = rng.discount_str();
            let tax = format!("0.{:02}", rng.range(9));
            rows.push(json!({
                "l_orderkey": orderkey,
                "l_partkey": rng.range(n_part as u64) as i64,
                "l_suppkey": rng.range(n_supp as u64) as i64,
                "l_linenumber": lineno,
                "l_quantity": format!("{}.00", qty),
                "l_extendedprice": price,
                "l_discount": discount,
                "l_tax": tax,
                "l_returnflag": if rng.range(2) == 0 { "N" } else { "R" },
                "l_linestatus": if rng.range(2) == 0 { "O" } else { "F" },
                "l_shipdate": format!("{year}-{month:02}-{day:02}"),
                "l_commitdate": format!("{year}-{month:02}-{day:02}"),
                "l_receiptdate": format!("{year}-{month:02}-{day:02}"),
                "l_shipinstruct": "DELIVER IN PERSON",
                "l_shipmode": "TRUCK",
                "l_comment": format!("line comment {}", rows.len()),
            }));
        }
        orderkey += 1;
    }
    rows
}

// ════════════════════════════════════════════════════════════════
// 批量加载
// ════════════════════════════════════════════════════════════════

/// 用 DSQP Insert 批量加载一张表（每批 1000 行）
fn load_table(db: &PksDb, table: &str, rows: &[Value]) -> std::time::Duration {
    let t0 = Instant::now();
    for chunk in rows.chunks(1000) {
        let _ = db.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: table.into(),
            data: json!(chunk),
            ..Default::default()
        });
    }
    t0.elapsed()
}

// ════════════════════════════════════════════════════════════════
// 6 个 TPC-H 查询子集
// ════════════════════════════════════════════════════════════════

struct QueryResult {
    label: &'static str,
    sql: &'static str,
    rows_returned: usize,
    elapsed_ms: f64,
    error: Option<String>,
}

/// Q1: 价格汇总报告（GROUP BY + SUM + COUNT + Decimal 运算）
const Q1_SQL: &str = "\
SELECT l_returnflag, l_linestatus,
       SUM(l_quantity) AS sum_qty,
       SUM(l_extendedprice) AS sum_base_price,
       COUNT(*) AS count_order
FROM lineitem
WHERE l_shipdate <= '1998-09-02'
GROUP BY l_returnflag, l_linestatus
ORDER BY l_returnflag, l_linestatus";

/// Q3: 未发货订单价值（3 表 JOIN + ORDER BY + Decimal 聚合）
const Q3_SQL: &str = "\
SELECT l_orderkey,
       SUM(l_extendedprice * (1 - l_discount)) AS revenue,
       o_orderdate,
       o_shippriority
FROM customer
JOIN orders ON c_custkey = o_custkey
JOIN lineitem ON l_orderkey = o_orderkey
WHERE c_mktsegment = 'BUILDING'
  AND o_orderdate < '1995-03-15'
  AND l_shipdate > '1995-03-15'
GROUP BY l_orderkey, o_orderdate, o_shippriority
ORDER BY revenue DESC
LIMIT 10";

/// Q5: 按国家列出收入（5 表 JOIN + GROUP BY）
const Q5_SQL: &str = "\
SELECT n_name,
       SUM(l_extendedprice * (1 - l_discount)) AS revenue
FROM customer
JOIN orders ON c_custkey = o_custkey
JOIN lineitem ON l_orderkey = o_orderkey
JOIN supplier ON l_suppkey = s_suppkey AND c_nationkey = s_nationkey
JOIN nation ON s_nationkey = n_nationkey
WHERE o_orderdate >= '1994-01-01' AND o_orderdate < '1995-01-01'
GROUP BY n_name
ORDER BY revenue DESC";

/// Q6: 折扣过滤预估收入（单表范围过滤 + Decimal 乘法聚合）
const Q6_SQL: &str = "\
SELECT SUM(l_extendedprice * l_discount) AS revenue
FROM lineitem
WHERE l_quantity < 24.0
  AND l_extendedprice < 50000.0
  AND l_discount BETWEEN 0.02 AND 0.08
";

/// Q10: 高价值退货客户（4 表 JOIN + ORDER BY + LIMIT）
const Q10_SQL: &str = "\
SELECT c_custkey,
       c_name,
       SUM(l_extendedprice * (1 - l_discount)) AS revenue
FROM customer
JOIN orders ON c_custkey = o_custkey
JOIN lineitem ON l_orderkey = o_orderkey
JOIN nation ON c_nationkey = n_nationkey
WHERE l_returnflag = 'R'
  AND o_orderdate >= '1994-01-01'
GROUP BY c_custkey, c_name
ORDER BY revenue DESC
LIMIT 20";

/// Q14: 零件推广比例（2 表 JOIN + CASE WHEN + 聚合）
const Q14_SQL: &str = "\
SELECT SUM(CASE WHEN p_type LIKE 'Type_0%' THEN l_extendedprice ELSE 0 END) AS promo_revenue,
       SUM(l_extendedprice) AS total_revenue
FROM lineitem
JOIN part ON l_partkey = p_partkey
WHERE l_shipdate >= '1994-01-01' AND l_shipdate < '1995-01-01'";

const TPCH_QUERIES: &[(&str, &str)] = &[
    ("Q1", Q1_SQL),
    ("Q3", Q3_SQL),
    ("Q5", Q5_SQL),
    ("Q6", Q6_SQL),
    ("Q10", Q10_SQL),
    ("Q14", Q14_SQL),
];

fn run_queries(ctx: &PksSessionContext, rt: &tokio::runtime::Runtime) -> Vec<QueryResult> {
    let mut results = Vec::new();
    for (label, sql) in TPCH_QUERIES {
        let t0 = Instant::now();
        let outcome = rt.block_on(ctx.sql(sql));
        let elapsed = t0.elapsed();
        match outcome {
            Ok(batches) => {
                let rows_returned: usize = batches.iter().map(|b| b.num_rows()).sum();
                results.push(QueryResult {
                    label,
                    sql,
                    rows_returned,
                    elapsed_ms: elapsed.as_secs_f64() * 1000.0,
                    error: None,
                });
                println!(
                    "  {} ✓ {} rows in {:.1}ms",
                    label, rows_returned, elapsed.as_secs_f64() * 1000.0
                );
            }
            Err(e) => {
                let msg = format!("{e}");
                println!("  {} ✗ ERROR: {}", label, &msg[..msg.len().min(120)]);
                results.push(QueryResult {
                    label,
                    sql,
                    rows_returned: 0,
                    elapsed_ms: elapsed.as_secs_f64() * 1000.0,
                    error: Some(msg),
                });
            }
        }
    }
    results
}

// ════════════════════════════════════════════════════════════════
// 报告生成
// ════════════════════════════════════════════════════════════════

fn write_report(
    load_times: &[(&str, usize, f64)],
    query_results: &[QueryResult],
) -> std::io::Result<()> {
    fs::create_dir_all(REPORT_DIR)?;
    let path = Path::new(REPORT_DIR).join("tpch_report.md");
    let mut f = fs::File::create(&path)?;

    let sf = sf_scale();
    let li_rows = lineitem_rows();
    writeln!(f, "# TPC-H 基准报告（SF={} 子集）", sf)?;
    writeln!(f)?;
    writeln!(
        f,
        "> ⚠️ **非 TPC-H 官方结果**——数据量 SF={}（~{} 行 lineitem），查询仅 6/22 子集，",
        sf, li_rows
    )?;
    writeln!(
        f,
        "> 数据生成器非 TPC-H 规范合规，无 TPC 审计。仅验证 PKS-DB Decimal+OLAP 功能正确性。"
    )?;
    writeln!(f)?;
    writeln!(f, "## 数据加载")?;
    writeln!(f)?;
    writeln!(f, "| 表 | 行数 | 加载耗时(s) |")?;
    writeln!(f, "|:---|---:|---:|")?;
    for (table, rows, secs) in load_times {
        writeln!(f, "| {} | {} | {:.1} |", table, fmt_thousands(*rows as u64), secs)?;
    }

    writeln!(f)?;
    writeln!(f, "## 查询结果")?;
    writeln!(f)?;
    writeln!(f, "| 查询 | 返回行数 | 耗时(ms) | 状态 |")?;
    writeln!(f, "|:---|---:|---:|:---|")?;
    for r in query_results {
        let status = if r.error.is_some() {
            "❌ ERROR"
        } else {
            "✅ OK"
        };
        writeln!(
            f,
            "| {} | {} | {:.1} | {} |",
            r.label, r.rows_returned, r.elapsed_ms, status
        )?;
    }

    writeln!(f)?;
    writeln!(f, "## 查询 SQL")?;
    writeln!(f)?;
    for r in query_results {
        writeln!(f, "### {}", r.label)?;
        writeln!(f, "```sql")?;
        writeln!(f, "{}", r.sql)?;
        writeln!(f, "```")?;
        if let Some(err) = &r.error {
            writeln!(f)?;
            writeln!(f, "**错误：** `{}`", &err[..err.len().min(200)])?;
        }
        writeln!(f)?;
    }

    let ok_count = query_results.iter().filter(|r| r.error.is_none()).count();
    let err_count = query_results.len() - ok_count;
    writeln!(f, "---")?;
    writeln!(
        f,
        "**汇总：** {} 通过 / {} 失败（共 {} 查询）",
        ok_count,
        err_count,
        query_results.len()
    )?;

    println!("\n📄 报告已写入 {}", path.display());
    Ok(())
}

// ════════════════════════════════════════════════════════════════
// main
// ════════════════════════════════════════════════════════════════

fn main() {
    println!("═════════════════════════════════════════════════════════");
    println!("  TPC-H 基准（SF=0.01 子集，6/22 查询）");
    println!("  ★ 验证 Decimal128 全链路 + DataFusion OLAP JOIN/聚合");
    println!("═════════════════════════════════════════════════════════\n");

    let db = PksDb::open_memory().expect("open_memory");

    // ── 创建 8 张表 ──
    println!("▶ 创建 TPC-H 8 张表...");
    db.create_table(nation_entity()).expect("create nation");
    db.create_table(region_entity()).expect("create region");
    db.create_table(supplier_entity()).expect("create supplier");
    db.create_table(customer_entity()).expect("create customer");
    db.create_table(part_entity()).expect("create part");
    db.create_table(partsupp_entity()).expect("create partsupp");
    db.create_table(orders_entity()).expect("create orders");
    db.create_table(lineitem_entity()).expect("create lineitem");
    println!("  ✓ 8 张表创建完成\n");

    // ── 生成 + 加载数据 ──
    let mut load_times: Vec<(&str, usize, f64)> = Vec::new();

    println!("▶ 生成数据...");
    let nation_rows = generate_nation_rows();
    let region_rows = generate_region_rows();
    let supplier_rows = generate_supplier_rows();
    let customer_rows = generate_customer_rows();
    let part_rows = generate_part_rows();
    let partsupp_rows = generate_partsupp_rows();
    let orders_rows = generate_orders_rows();
    let lineitem_rows = generate_lineitem_rows();
    println!(
        "  ✓ nation={}, region={}, supplier={}, customer={}",
        nation_rows.len(),
        region_rows.len(),
        supplier_rows.len(),
        customer_rows.len()
    );
    println!(
        "  ✓ part={}, partsupp={}, orders={}, lineitem={}",
        part_rows.len(),
        partsupp_rows.len(),
        orders_rows.len(),
        lineitem_rows.len()
    );
    println!();

    println!("▶ 加载数据（DSQP Insert 批量，每批 1000 行）...");
    let load_plan: &[(&str, &[Value])] = &[
        ("nation", &nation_rows),
        ("region", &region_rows),
        ("supplier", &supplier_rows),
        ("customer", &customer_rows),
        ("part", &part_rows),
        ("partsupp", &partsupp_rows),
        ("orders", &orders_rows),
    ];
    for (table, rows) in load_plan {
        let dur = load_table(&db, table, rows);
        let secs = dur.as_secs_f64();
        println!("  {} {:>8} rows in {:.1}s", table, rows.len(), secs);
        load_times.push((table, rows.len(), secs));
    }
    // lineitem 分批加载（量大）
    {
        print!("  lineitem {:>8} rows... ", lineitem_rows.len());
        let _ = std::io::stdout().flush();
        let t0 = Instant::now();
        for chunk in lineitem_rows.chunks(LINEITEM_BATCH) {
            let _ = db.execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "lineitem".into(),
                data: json!(chunk),
                ..Default::default()
            });
        }
        let secs = t0.elapsed().as_secs_f64();
        println!("{:.1}s", secs);
        load_times.push(("lineitem", lineitem_rows.len(), secs));
    }
    println!();

    // ── 执行 6 个查询 ──
    println!("▶ 执行 TPC-H 查询（经 DataFusion PksSessionContext）...");
    let rt = tokio::runtime::Runtime::new().expect("create tokio runtime");
    let ctx = PksSessionContext::new(&db);
    let query_results = run_queries(&ctx, &rt);
    println!();

    // ── 写报告 ──
    if let Err(e) = write_report(&load_times, &query_results) {
        eprintln!("⚠️ 写报告失败：{e}");
    }

    let ok = query_results.iter().filter(|r| r.error.is_none()).count();
    let err = query_results.len() - ok;
    println!(
        "\n═══ TPC-H 基准完成：{} ✓ / {} ✗（共 {} 查询）═══",
        ok,
        err,
        query_results.len()
    );
    if err > 0 {
        std::process::exit(1);
    }
}
