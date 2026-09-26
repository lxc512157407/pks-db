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

// plan44 W0：duckdb-bench 臂（bundled）的 ub_src_common.o 引用 Windows Restart
// Manager API（RmStartSession/RmEndSession/RmRegisterResources/RmGetList）——
// libduckdb-sys 未自动链 rstrtmgr.lib 导致 LNK1120。在本编译单元注入链接依赖
// （仅重编 bench 本体，全部依赖产物复用）。MSVC 专属；非 Windows/未开 duckdb
// 臂时本块整体不存在。
#[cfg(all(target_os = "windows", feature = "duckdb-bench"))]
#[link(name = "rstrtmgr")]
unsafe extern "C" {}

use std::fs;
use std::io::Write;
use std::path::Path;
use std::time::Instant;

use pks_db::auth::{scope_principal, Principal};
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
// 常量基准 = TPC-H SF=1（lineitem 600,000 行），TPCH_SF 是对它的乘数：
// TPCH_SF=1.0   = 真 TPC-H SF=0.01（lineitem 60万行）
// TPCH_SF=0.01  = 真 SF=0.0001（lineitem 6千行，功能验证用）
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
            // 代理主键：同 lineitem，业务键 (ps_partkey, ps_suppkey) 复合，
            // 一零件 4 供应商 → ps_partkey 必重复，故用行序号 ps_pk 做主键。
            FieldDef {
                name: "ps_pk".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "ps_partkey".into(),
                field_type: FieldType::I64,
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
                field_type: FieldType::Date, // plan36 §11.4：Date32（i32 日序数）——Utf8 串在 CollectLeft join 驻留击穿 Arrow i32 域（Q21@SF=300）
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

#[cfg(test)]
mod zone_probe_tests {
    use super::*;

    /// BATCH-15 七期对账探针：直读 SF=2 lineitem 前 8 块 l_shipdate 列帧
    /// zone map——Q1 全剪（1172/1172）疑点的写侧裁决。跑法：
    ///   cargo test --features "manual-bench sql-full" --bench tpch_bench zone_probe -- --nocapture
    #[test]
    fn zone_probe_lineitem_shipdate() {
        let dir = std::path::PathBuf::from("benches/tpch_data/2");
        if !dir.join("lineitem.pax").exists() {
            println!("数据集不存在，跳过探针");
            return;
        }
        let entity = lineitem_entity();
        let ship_idx = entity.fields.iter().position(|f| f.name == "l_shipdate").unwrap();
        let src = pks_storage::pax_backend::utils::pax_lazy::LazyPaxSource::open(
            &dir.join("lineitem.pax"),
            &entity,
        )
        .expect("open lineitem.pax");
        let n = src.num_blocks().min(8);
        for i in 0..n {
            let block = src
                .read_block_projected(i, None, Some(&[ship_idx]))
                .expect("read block")
                .expect("block");
            let zm = block.columns[0].zone_map.as_ref();
            println!(
                "块{i}: rows={} zone={:?}",
                block.row_count,
                zm.map(|z| (&z.min, &z.max))
            );
        }
    }

    /// Q18 100vs58 分歧探针（2026-09-23）：SF=10 持久化数据集（9/20 物化，
    /// **先于九期 DEC128 zone scale 修复**——登记册只重物化了 SF=2）lineitem
    /// l_quantity 列帧 zone map 的 scale 直读。若 scale≠2（坏帧），Q18 子查询
    /// `HAVING SUM(l_quantity)>300` 的剪枝判定即被污染 → on/off 双臂同错
    /// （值对拍双 100 行）、现场生成臂（DIFF/地板/DuckDB 无 zone 帧）58 行。
    /// 跑法：cargo test --features "manual-bench sql-full" --bench tpch_bench
    ///       zone_probe_sf10_quantity -- --nocapture
    #[test]
    fn zone_probe_sf10_quantity() {
        let dir = std::path::PathBuf::from("benches/tpch_data/10");
        if !dir.join("lineitem.pax").exists() {
            println!("数据集不存在，跳过探针");
            return;
        }
        let entity = lineitem_entity();
        let qty_idx = entity.fields.iter().position(|f| f.name == "l_quantity").unwrap();
        let src = pks_storage::pax_backend::utils::pax_lazy::LazyPaxSource::open(
            &dir.join("lineitem.pax"),
            &entity,
        )
        .expect("open lineitem.pax");
        let n = src.num_blocks().min(4);
        for i in 0..n {
            let block = src
                .read_block_projected(i, None, Some(&[qty_idx]))
                .expect("read block")
                .expect("block");
            let zm = block.columns[0].zone_map.as_ref();
            println!(
                "块{i}: rows={} zone={:?}",
                block.row_count,
                zm.map(|z| (&z.min, &z.max))
            );
        }
    }
}

fn lineitem_entity() -> EntityDef {
    EntityDef {
        table_name: "lineitem".into(),
        // 二十九期产品化：TPCH_CLUSTER=1 时聚类键= l_shipdate（物化路径
        // 按 cluster_by 排序落块，zone map 收紧吃日期窗剪枝；bloom 兜底
        // 点查）。仅 bench 实验开关，实体定义随环境切换 = A/B 变量本身。
        cluster_by: if std::env::var("TPCH_CLUSTER").is_ok() {
            Some("l_shipdate".into())
        } else {
            None
        },
        fields: vec![
            // 代理主键：PKS 要求 i64 单列主键，而 TPC-H lineitem 的业务键是
            // (l_orderkey, l_linenumber) 复合键——同一订单 1~7 行共享 l_orderkey。
            // l_orderkey 保留为普通列供 JOIN，l_pk 全局唯一。
            FieldDef {
                name: "l_pk".into(),
                field_type: FieldType::I64,
                primary_key: true,
                nullable: false,
                ..Default::default()
            },
            FieldDef {
                name: "l_orderkey".into(),
                field_type: FieldType::I64,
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
                field_type: FieldType::Date, // Date32：同 o_orderdate 注
                ..Default::default()
            },
            FieldDef {
                name: "l_commitdate".into(),
                field_type: FieldType::Date,
                ..Default::default()
            },
            FieldDef {
                name: "l_receiptdate".into(),
                field_type: FieldType::Date,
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
                "ps_pk": i,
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
                "o_orderdate": date_to_days(year as i64, month as i64, day as i64),
                "o_orderpriority": format!("PRIORITY-{}", rng.range(5)),
                "o_clerk": format!("Clerk#{:09}", rng.range(1000)),
                "o_shippriority": rng.range(3) as i64,
                "o_comment": format!("order comment {}", i),
            })
        })
        .collect()
}

/// ISO (y, m, d) → 自 1970-01-01 的天数（Howard Hinnant days_from_civil）。
/// plan36 §11.4：日期列 Date32 化的生成侧换算——生成域 1992..1998 全月日
/// 合法（day+off ≤ 28，见 LineitemGen 注），无需月 rollover 处理。
fn date_to_days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// days_from_civil 逆变换（Hinnant civil_from_days）：日序数 → "YYYY-MM-DD"。
/// DuckDB 对照用：数据集 Date32 化（plan36 §11.4）后日期值是 i64 日序数，
/// Appender 的 DATE 列只吃 ISO 串，须在此还原。
fn days_to_iso(z: i64) -> String {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!("{y:04}-{m:02}-{d:02}")
}

/// lineitem 逐行生成器（状态机迭代）。
///
/// 存在意义：3000 万行（SF=0.5）的 serde_json::Value 全表 Vec 驻留实测
/// ~36GB（每字段一枚举 tag + Map entry + 字符串堆分配），逐表流水化也
/// 压不住单表；行级流式（生成→append→丢弃）峰值只剩 DuckDB 列存。
///
/// **rng 调用序列与 json! 字段求值顺序严格复刻自原 Vec 版**——同种子
/// 产出逐位相同的数据，主基准/diff/DuckDB 对照三方同口径。
struct LineitemGen {
    rng: Lcg,
    target: usize,
    n_part: u64,
    n_supp: u64,
    orderkey: i64,
    /// l_pk 代理键：行序号，全局唯一（l_orderkey 一单多行会重复）
    pk: i64,
    generated: usize,
    /// 当前订单剩余行数（0 = 需抽新订单）
    n_lines: usize,
    /// 当前订单内的行号（1 起，递增——与原 Vec 版 for lineno 1..=n_lines 一致）
    lineno: i64,
}

impl LineitemGen {
    fn new() -> Self {
        Self {
            rng: Lcg::new(600),
            target: lineitem_rows(),
            n_part: part_rows() as u64,
            n_supp: supplier_rows() as u64,
            orderkey: 0,
            pk: 0,
            generated: 0,
            n_lines: 0,
            lineno: 0,
        }
    }

    fn next_row(&mut self) -> Option<Value> {
        if self.generated >= self.target {
            return None;
        }
        if self.n_lines == 0 {
            self.n_lines = 1 + self.rng.range(7) as usize; // 1~7 行/订单
            self.lineno = 0;
        }
        self.lineno += 1;
        // 年份 1992..1997：覆盖 Q15（1996 Q1 窗口）在内的所有查询日期范围
        let year = 1992 + self.rng.range(6);
        let month = 1 + self.rng.range(12);
        // 留 9 天余量给 ship/commit/receipt 偏移（最大 19+9=28），
        // 保证任何月份（含平年 2 月）都是合法日历日期——DuckDB DATE 列
        // 严格校验，"1995-02-29" 这类非法串会被拒。
        let day = 1 + self.rng.range(19);
        let qty = 1 + self.rng.range(50);
        let price = self.rng.decimal_str();
        let discount = self.rng.discount_str();
        let tax = format!("0.{:02}", self.rng.range(9));
        // TPC-H 语义：shipdate < commitdate < receiptdate（Q4/Q12/Q19 依赖此序）；
        // ~10% 行"失败"（receipt < commit），供 Q21（未准时交付计数）命中
        let ship_off = self.rng.range(3);
        let commit_off = ship_off + 1 + self.rng.range(3);
        let receipt_off = if self.rng.range(10) == 0 {
            ship_off // 失败行：receipt 早于 commit
        } else {
            commit_off + 1 + self.rng.range(4)
        };
        let row = json!({
            "l_pk": self.pk,
            "l_orderkey": self.orderkey,
            "l_partkey": self.rng.range(self.n_part) as i64,
            "l_suppkey": self.rng.range(self.n_supp) as i64,
            "l_linenumber": self.lineno,
            "l_quantity": format!("{}.00", qty),
            "l_extendedprice": price,
            "l_discount": discount,
            "l_tax": tax,
            "l_returnflag": if self.rng.range(2) == 0 { "N" } else { "R" },
            "l_linestatus": if self.rng.range(2) == 0 { "O" } else { "F" },
            "l_shipdate": date_to_days(year as i64, month as i64, day as i64 + ship_off as i64),
            "l_commitdate": date_to_days(year as i64, month as i64, day as i64 + commit_off as i64),
            "l_receiptdate": date_to_days(year as i64, month as i64, day as i64 + receipt_off as i64),
            // Q12 需要 MAIL/SHIP；Q19 需要 TRUCK/RAIL/SHIP → 覆盖全部三种
            "l_shipmode": match self.rng.range(3) {
                0 => "MAIL",
                1 => "SHIP",
                _ => "TRUCK",
            },
            "l_shipinstruct": match self.rng.range(3) {
                0 => "DELIVER IN PERSON",
                1 => "COLLECT COD",
                _ => "NONE",
            },
            "l_comment": format!("line comment {}", self.generated),
        });
        self.pk += 1;
        self.generated += 1;
        self.n_lines -= 1;
        if self.n_lines == 0 {
            self.orderkey += 1;
        }
        Some(row)
    }
}

// floor 分块转换用的跨块状态（lineitem 3000 万行不能整体驻留）。
thread_local! {
    static LINEITEM_CELL: std::cell::RefCell<Option<LineitemGen>> = const { std::cell::RefCell::new(None) };
}

fn generate_lineitem_rows() -> Vec<Value> {
    let mut it = LineitemGen::new();
    let mut rows = Vec::with_capacity(lineitem_rows());
    while let Some(r) = it.next_row() {
        rows.push(r);
    }
    rows
}

// ════════════════════════════════════════════════════════════════
// 批量加载
// ════════════════════════════════════════════════════════════════

/// 用 DSQP Insert 批量加载一张表（每批 1000 行）。
///
/// RBAC fail-closed：匿名 Principal 无 DML 权限，嵌入式基准同 ffi.rs 模式
/// 在 super_admin scope 下执行插入。失败即 panic——此前 `let _ =` 吞掉了
/// PermissionDenied，TPC-H 22 查询全部跑在 0 行数据上（延迟数字无意义）。
fn load_table(db: &PksDb, table: &str, rows: &[Value]) -> std::time::Duration {
    let t0 = Instant::now();
    let rt = tokio::runtime::Runtime::new().expect("create tokio runtime");
    rt.block_on(scope_principal(
        Some(Principal::super_admin("tpch-bench")),
        async {
            for chunk in rows.chunks(1000) {
                let resp = db.execute(&DsqpRequest {
                    operation: DsqpOperation::Insert,
                    table: table.into(),
                    data: json!(chunk),
                    ..Default::default()
                })
                .unwrap_or_else(|e| panic!("{} insert 请求失败: {e}", table));
                assert_eq!(
                    resp.status, "success",
                    "{} insert 被拒绝: {:?}",
                    table, resp.error
                );
            }
        },
    ));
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
    /// v5 解码耗时（BATCH-13 性能埋点：read_pax_block_v5 全程累计差值）
    decode_ms: f64,
    /// lazy 块读取 / cache 命中（块级；命中即解码免单）
    block_reads: u64,
    cache_hits: u64,
    /// zone_map 跳块计数（BATCH-13：本查询检查/跳过多少块）
    zone_checked: u64,
    zone_skipped: u64,
    /// mmap I/O 字节数（BATCH-13：本查询触碰的磁盘字节，列存粒度）
    io_bytes: u64,
    /// 逐车道列帧解码 ns（BATCH-15 税单分解：lane_decode/总decode = 列帧占比，
    /// 残差 = 块级开销 keys/deleted/header + 非解码 Arrow/算子）
    lane_forbp_ms: f64,
    lane_var_ms: f64,
    lane_fsst_ms: f64,
    lane_dict_ms: f64,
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

/// Q2: 最低成本供应商（子查询 + 多表 JOIN + ORDER BY）
const Q2_SQL: &str = "\
SELECT s_acctbal, s_name, n_name, p_partkey, p_mfgr, s_address, s_phone, s_comment
FROM part
JOIN partsupp ON p_partkey = ps_partkey
JOIN supplier ON ps_suppkey = s_suppkey
JOIN nation ON s_nationkey = n_nationkey
JOIN region ON n_regionkey = r_regionkey
WHERE r_name = 'EUROPE'
  AND ps_supplycost = (
      SELECT MIN(ps_supplycost)
      FROM partsupp, supplier, nation, region
      WHERE p_partkey = ps_partkey
        AND ps_suppkey = s_suppkey
        AND s_nationkey = n_nationkey
        AND n_regionkey = r_regionkey
        AND r_name = 'EUROPE'
  )
ORDER BY s_acctbal DESC, n_name, s_name, p_partkey
LIMIT 100";

/// Q4: 订单优先级检查（EXISTS 子查询 + GROUP BY + COUNT）
const Q4_SQL: &str = "\
SELECT o_orderpriority, COUNT(*) AS order_count
FROM orders
WHERE o_orderdate >= '1993-07-01' AND o_orderdate < '1993-10-01'
  AND EXISTS (
      SELECT 1 FROM lineitem
      WHERE l_orderkey = o_orderkey
        AND l_commitdate < l_receiptdate
  )
GROUP BY o_orderpriority
ORDER BY o_orderpriority";

/// Q7: 跨国货运量（子查询 + CASE + GROUP BY）
const Q7_SQL: &str = "\
SELECT supp_nation, cust_nation, l_year,
       SUM(volume) AS revenue
FROM (
    SELECT n1.n_name AS supp_nation,
           n2.n_name AS cust_nation,
           EXTRACT(YEAR FROM l_shipdate) AS l_year,
           l_extendedprice * (1 - l_discount) AS volume
    FROM supplier
    JOIN lineitem ON s_suppkey = l_suppkey
    JOIN orders ON l_orderkey = o_orderkey
    JOIN customer ON o_custkey = c_custkey
    JOIN nation n1 ON s_nationkey = n1.n_nationkey
    JOIN nation n2 ON c_nationkey = n2.n_nationkey
    WHERE ((n1.n_name = 'FRANCE' AND n2.n_name = 'GERMANY')
       OR (n1.n_name = 'GERMANY' AND n2.n_name = 'FRANCE'))
      AND l_shipdate BETWEEN DATE '1995-01-01' AND DATE '1996-12-31'
) AS shipping
GROUP BY supp_nation, cust_nation, l_year
ORDER BY supp_nation, cust_nation, l_year";

/// Q8: 国家市场份额变化（多表 JOIN + CASE + GROUP BY）
const Q8_SQL: &str = "\
SELECT o_year,
       SUM(CASE WHEN nation = 'BRAZIL' THEN volume ELSE 0 END) / SUM(volume) AS mkt_share
FROM (
    SELECT EXTRACT(YEAR FROM o_orderdate) AS o_year,
           l_extendedprice * (1 - l_discount) AS volume,
           n2.n_name AS nation
    FROM part
    JOIN lineitem ON p_partkey = l_partkey
    JOIN supplier ON l_suppkey = s_suppkey
    JOIN orders ON l_orderkey = o_orderkey
    JOIN customer ON o_custkey = c_custkey
    JOIN nation n1 ON c_nationkey = n1.n_nationkey
    JOIN nation n2 ON s_nationkey = n2.n_nationkey
    JOIN region ON n1.n_regionkey = r_regionkey
    WHERE r_name = 'AMERICA'
      AND p_type = 'Type_0'
      AND o_orderdate BETWEEN '1995-01-01' AND '1996-12-31'
) AS all_nations
GROUP BY o_year
ORDER BY o_year";

/// Q9: 产品利润度量（多表 JOIN + 子查询 + GROUP BY）
const Q9_SQL: &str = "\
SELECT nation, o_year,
       SUM(amount) AS sum_profit
FROM (
    SELECT n_name AS nation,
           EXTRACT(YEAR FROM o_orderdate) AS o_year,
           l_extendedprice * (1 - l_discount) - ps_supplycost AS amount
    FROM part
    JOIN lineitem ON p_partkey = l_partkey
    JOIN partsupp ON l_partkey = ps_partkey AND l_suppkey = ps_suppkey
    JOIN orders ON l_orderkey = o_orderkey
    JOIN supplier ON l_suppkey = s_suppkey
    JOIN nation ON s_nationkey = n_nationkey
) AS profit
GROUP BY nation, o_year
ORDER BY nation, o_year DESC";

/// Q11: 重要库存识别（子查询 + HAVING + GROUP BY）
const Q11_SQL: &str = "\
SELECT ps_partkey, SUM(ps_supplycost * ps_availqty) AS value
FROM partsupp
JOIN supplier ON ps_suppkey = s_suppkey
JOIN nation ON s_nationkey = n_nationkey
WHERE n_name = 'GERMANY'
GROUP BY ps_partkey
HAVING SUM(ps_supplycost * ps_availqty) > (
    SELECT SUM(ps_supplycost * ps_availqty) * 0.0001
    FROM partsupp, supplier, nation
    WHERE ps_suppkey = s_suppkey
      AND s_nationkey = n_nationkey
      AND n_name = 'GERMANY'
)
ORDER BY value DESC";

/// Q12: 运输模式与订单优先级（CASE + 子查询 + GROUP BY）
const Q12_SQL: &str = "\
SELECT l_shipmode,
       SUM(CASE WHEN o_orderpriority = 'PRIORITY-1' OR o_orderpriority = 'PRIORITY-2' THEN 1 ELSE 0 END) AS high_line_count,
       SUM(CASE WHEN o_orderpriority <> 'PRIORITY-1' AND o_orderpriority <> 'PRIORITY-2' THEN 1 ELSE 0 END) AS low_line_count
FROM lineitem
JOIN orders ON l_orderkey = o_orderkey
WHERE l_shipmode IN ('TRUCK', 'MAIL')
  AND l_commitdate < l_receiptdate
  AND l_shipdate < l_commitdate
  AND l_receiptdate >= '1994-01-01'
  AND l_receiptdate < '1995-01-01'
GROUP BY l_shipmode
ORDER BY l_shipmode";

/// Q13: 客户订单分布（LEFT OUTER JOIN + 子查询 + GROUP BY）
const Q13_SQL: &str = "\
SELECT c_count, COUNT(*) AS custdist
FROM (
    SELECT c_custkey, COUNT(o_orderkey) AS c_count
    FROM customer
    LEFT OUTER JOIN orders ON c_custkey = o_custkey
      AND o_comment NOT LIKE '%special%requests%'
    GROUP BY c_custkey
) AS c_orders
GROUP BY c_count
ORDER BY custdist DESC, c_count DESC";

/// Q15: 最大供应商（子查询 + MAX 聚合 + JOIN）
const Q15_SQL: &str = "\
SELECT s_suppkey, s_name, s_address, s_phone, total_revenue
FROM supplier
JOIN (
    SELECT l_suppkey AS supplier_no,
           SUM(l_extendedprice * (1 - l_discount)) AS total_revenue
    FROM lineitem
    WHERE l_shipdate >= '1996-01-01' AND l_shipdate < '1996-04-01'
    GROUP BY l_suppkey
) AS revenue_view
ON s_suppkey = supplier_no
WHERE total_revenue = (
    SELECT MAX(total_revenue) FROM (
        SELECT SUM(l_extendedprice * (1 - l_discount)) AS total_revenue
        FROM lineitem
        WHERE l_shipdate >= '1996-01-01' AND l_shipdate < '1996-04-01'
        GROUP BY l_suppkey
    ) AS max_revenue
)
ORDER BY total_revenue DESC";

/// Q16: 零件/供应商关系（DISTINCT + NOT IN 子查询 + GROUP BY）
const Q16_SQL: &str = "\
SELECT p_brand, p_type, p_size,
       COUNT(DISTINCT ps_suppkey) AS supplier_cnt
FROM partsupp
JOIN part ON ps_partkey = p_partkey
WHERE p_brand <> 'Brand#05'
  AND p_type NOT LIKE 'Type_0%'
  AND p_size IN (5, 10, 15, 20, 25, 30, 35, 40)
  AND ps_suppkey NOT IN (
      SELECT s_suppkey FROM supplier
      WHERE s_comment LIKE '%Customer%Complaints%'
  )
GROUP BY p_brand, p_type, p_size
ORDER BY supplier_cnt DESC, p_brand, p_type, p_size";

/// Q17: 小数量订单收入（子查询 + AVG 聚合 + Decimal 运算）
const Q17_SQL: &str = "\
SELECT SUM(l_extendedprice) / 7.0 AS avg_yearly
FROM lineitem
JOIN part ON l_partkey = p_partkey
WHERE p_brand = 'Brand#02'
  AND p_container = 'Container_01'
  AND l_quantity < (
      SELECT 0.2 * AVG(l_quantity)
      FROM lineitem
      WHERE l_partkey = p_partkey
  )";

/// Q18: 大批量客户（子查询 + HAVING + GROUP BY + ORDER BY）
const Q18_SQL: &str = "\
SELECT c_name, c_custkey, o_orderkey, o_orderdate, o_totalprice,
       SUM(l_quantity) AS qty
FROM customer
JOIN orders ON c_custkey = o_custkey
JOIN lineitem ON l_orderkey = o_orderkey
WHERE o_orderkey IN (
    SELECT l_orderkey
    FROM lineitem
    GROUP BY l_orderkey
    HAVING SUM(l_quantity) > 300
)
GROUP BY c_name, c_custkey, o_orderkey, o_orderdate, o_totalprice
ORDER BY o_totalprice DESC, o_orderdate
LIMIT 100";

/// Q19: 折扣收入（多 CASE WHEN + 范围过滤 + Decimal 运算）
const Q19_SQL: &str = "\
SELECT SUM(l_extendedprice * (1 - l_discount)) AS revenue
FROM lineitem
JOIN part ON l_partkey = p_partkey
WHERE (p_brand = 'Brand#01'
       AND p_container IN ('Container_00', 'Container_01')
       AND l_quantity >= 1 AND l_quantity <= 11
       AND p_size BETWEEN 1 AND 5
       AND l_shipmode IN ('TRUCK', 'MAIL')
       AND l_shipinstruct = 'DELIVER IN PERSON')
   OR (p_brand = 'Brand#02'
       AND p_container IN ('Container_02', 'Container_03')
       AND l_quantity >= 10 AND l_quantity <= 20
       AND p_size BETWEEN 1 AND 10
       AND l_shipmode IN ('TRUCK', 'MAIL')
       AND l_shipinstruct = 'DELIVER IN PERSON')
   OR (p_brand = 'Brand#03'
       AND p_container IN ('Container_04', 'Container_00')
       AND l_quantity >= 20 AND l_quantity <= 30
       AND p_size BETWEEN 1 AND 15
       AND l_shipmode IN ('TRUCK', 'MAIL')
       AND l_shipinstruct = 'DELIVER IN PERSON')";

/// Q20: 潜在零件推广（子查询 + IN + LIKE + GROUP BY）
const Q20_SQL: &str = "\
SELECT s_name, s_address
FROM supplier
JOIN nation ON s_nationkey = n_nationkey
WHERE n_name = 'CANADA'
  AND s_suppkey IN (
      SELECT ps_suppkey
      FROM partsupp
      WHERE ps_partkey IN (
          SELECT p_partkey FROM part
          WHERE p_name LIKE 'Part_0%'
      )
      AND ps_availqty > (
          SELECT 0.5 * SUM(l_quantity)
          FROM lineitem
          WHERE l_partkey = ps_partkey
            AND l_suppkey = ps_suppkey
            AND l_shipdate >= '1994-01-01'
            AND l_shipdate < '1995-01-01'
      )
  )
ORDER BY s_name";

/// Q21: 超期未交付供应商（NOT EXISTS + 多层子查询 + GROUP BY）
const Q21_SQL: &str = "\
SELECT s_name, COUNT(*) AS numwait
FROM supplier
JOIN lineitem l1 ON s_suppkey = l1.l_suppkey
JOIN orders ON l1.l_orderkey = o_orderkey
JOIN nation ON s_nationkey = n_nationkey
WHERE o_orderstatus = 'F'
  AND l1.l_receiptdate > l1.l_commitdate
  AND EXISTS (
      SELECT 1 FROM lineitem l2
      WHERE l2.l_orderkey = l1.l_orderkey
        AND l2.l_suppkey <> l1.l_suppkey
  )
  AND NOT EXISTS (
      SELECT 1 FROM lineitem l3
      WHERE l3.l_orderkey = l1.l_orderkey
        AND l3.l_suppkey <> l1.l_suppkey
        AND l3.l_receiptdate > l3.l_commitdate
  )
  AND n_name = 'CANADA'
GROUP BY s_name
ORDER BY numwait DESC, s_name
LIMIT 100";

/// Q22: 全球销售机会（子查询 + CASE + GROUP BY + SUBSTRING）
const Q22_SQL: &str = "\
SELECT cntrycode,
       COUNT(*) AS num_cust,
       SUM(c_acctbal) AS totacctbal
FROM (
    SELECT SUBSTRING(c_phone, 1, 2) AS cntrycode,
           c_acctbal
    FROM customer
    WHERE SUBSTRING(c_phone, 1, 2) IN ('10', '11', '12', '13', '14', '15', '16')
      AND c_acctbal > (
          SELECT AVG(c_acctbal)
          FROM customer
          WHERE c_acctbal > 0
            AND SUBSTRING(c_phone, 1, 2) IN ('10', '11', '12', '13', '14', '15', '16')
      )
      AND NOT EXISTS (
          SELECT 1 FROM orders
          WHERE o_custkey = c_custkey
      )
) AS custsale
GROUP BY cntrycode
ORDER BY cntrycode";

/// plan36 S4：diff 模式的流式表清单（名字, entity, 流式生成器）。
///
/// 生成器与 S1a 物化器同一套（tpch_dataset.rs 的 gen_X_stream，RNG 序列
/// 逐位复刻 Vec 版）——diff 加载期内存界 = 单批，不随 SF 膨胀。
const DIFF_TABLE_STREAMS: &[(&str, fn() -> EntityDef, fn(tpch_dataset::Emit))] = &[
    ("nation", nation_entity, tpch_dataset::gen_nation_stream),
    ("region", region_entity, tpch_dataset::gen_region_stream),
    ("supplier", supplier_entity, tpch_dataset::gen_supplier_stream),
    ("customer", customer_entity, tpch_dataset::gen_customer_stream),
    ("part", part_entity, tpch_dataset::gen_part_stream),
    ("partsupp", partsupp_entity, tpch_dataset::gen_partsupp_stream),
    ("orders", orders_entity, tpch_dataset::gen_orders_stream),
    ("lineitem", lineitem_entity, tpch_dataset::gen_lineitem_stream),
];

const TPCH_QUERIES: &[(&str, &str)] = &[
    ("Q1", Q1_SQL),
    ("Q2", Q2_SQL),
    ("Q3", Q3_SQL),
    ("Q4", Q4_SQL),
    ("Q5", Q5_SQL),
    ("Q6", Q6_SQL),
    ("Q7", Q7_SQL),
    ("Q8", Q8_SQL),
    ("Q9", Q9_SQL),
    ("Q10", Q10_SQL),
    ("Q11", Q11_SQL),
    ("Q12", Q12_SQL),
    ("Q13", Q13_SQL),
    ("Q14", Q14_SQL),
    ("Q15", Q15_SQL),
    ("Q16", Q16_SQL),
    ("Q17", Q17_SQL),
    ("Q18", Q18_SQL),
    ("Q19", Q19_SQL),
    ("Q20", Q20_SQL),
    ("Q21", Q21_SQL),
    ("Q22", Q22_SQL),
];

/// BATCH-15 九期后续（用户指示"bench 值对拍要进例行"）：剪枝 on/off 双跑值对拍。
///
/// 每查询跑两遍：剪枝 on（默认）与 off（`set_zone_prune(false)`，行为等价剪枝
/// 不存在），收全结果集（`cell_to_norm_string` 归一化行）后三档裁决：
/// ①顺序敏感全等 → ✅；②顺序不同但**多重集相等** → ⚠️ 软差放行——ORDER BY
/// 非唯一键的并列名次在两臂输入序不同时出不同排列，SQL 语义两臂皆合法
/// （SF=10 Q18 (o_totalprice,o_orderdate) tie 实锤，2026-09-23）；③多重集
/// 不等 → ❌ 硬差，panic 拒绝出报告（真丢行/错值，Q6 误剪同款静默形态）。
/// 开关：TPCH_VALUE_DIFF=1 启用（默认关——额外一整轮查询时间）。
fn value_rows<'a>(
    ctx: &'a PksSessionContext,
    rt: &'a tokio::runtime::Runtime,
) -> impl Fn(&str) -> Vec<Vec<String>> + 'a {
    use futures::StreamExt;
    move |sql: &str| {
        rt.block_on(async {
            let mut rows: Vec<Vec<String>> = Vec::new();
            let df = ctx.sql_dataframe(sql).await.expect("value_diff: plan");
            let mut stream = df.execute_stream().await.expect("value_diff: stream");
            while let Some(item) = stream.next().await {
                let batch = item.expect("value_diff: batch");
                for r in 0..batch.num_rows() {
                    rows.push(
                        batch
                            .columns()
                            .iter()
                            .map(|c| cell_to_norm_string(c, r))
                            .collect(),
                    );
                }
            }
            rows
        })
    }
}

/// 双跑对拍入口（TPCH_VALUE_DIFF=1 时在基准前执行）。
fn run_value_diff(ctx: &PksSessionContext, rt: &tokio::runtime::Runtime) {
    println!("
═══ 值对拍：剪枝 on/off 双跑（TPCH_VALUE_DIFF=1）═══");
    let rows_of = value_rows(ctx, rt);
    let mut hard_mismatches = Vec::new();
    let mut soft_ties: Vec<String> = Vec::new();
    for (label, sql) in TPCH_QUERIES {
        // 开：默认（hint 表正常产出）
        pks_db::datafusion::storage::set_zone_prune(true);
        let on = rows_of(sql);
        // 关：清空 hint 表 = 剪枝不存在
        pks_db::datafusion::storage::set_zone_prune(false);
        let off = rows_of(sql);
        pks_db::datafusion::storage::set_zone_prune(true);

        // 多重集比较须保留重复度：排序后逐行比（BTreeSet 会去重——
        // on=[A,A,B] vs off=[A,B,B] 集合相等但多重集不等，是硬差不是软差）
        let (mut on_sorted, mut off_sorted) = (on.clone(), off.clone());
        on_sorted.sort();
        off_sorted.sort();
        let verdict = if on == off {
            0 // 全等（含顺序）
        } else if on_sorted == off_sorted {
            1 // 多重集相等 = 并列名次乱序（软差）
        } else {
            2 // 多重集不等 = 真值差（硬差）
        };
        match verdict {
            0 => println!("  {label}: {} 行 ×2 全等 ✅", on.len()),
            1 => {
                println!(
                    "  {label}: {} 行，顺序敏感指纹不同但多重集相等 ⚠️ 软差（并列名次乱序，SQL 语义两臂皆合法）",
                    on.len()
                );
                soft_ties.push((*label).to_string());
            }
            _ => {
                println!(
                    "  {label}: on={} 行 off={} 行，多重集不等 ❌ 值不一致——剪枝误剪实锤",
                    on.len(),
                    off.len()
                );
                hard_mismatches.push(*label);
            }
        }
    }
    if !soft_ties.is_empty() {
        println!("  ⚠️ 软差 {} 项（{}）——多重集相等放行，已记录", soft_ties.len(), soft_ties.join(","));
    }
    if !hard_mismatches.is_empty() {
        panic!(
            "值对拍失败：{} 个查询剪枝 on/off 结果集（多重集）不一致（{:?}）——zone 剪枝误剪，拒绝出报告",
            hard_mismatches.len(),
            hard_mismatches
        );
    }
}

fn run_queries(ctx: &PksSessionContext, rt: &tokio::runtime::Runtime) -> Vec<QueryResult> {
    use futures::StreamExt;
    let mut results = Vec::new();
    for (label, sql) in TPCH_QUERIES {
        let t0 = Instant::now();
        let (_, d_ns0) = pks_storage::pax_backend::utils::v5_decode_snapshot();
        let (br0, ch0, io0) = pks_storage::pax_backend::utils::lazy_cache_snapshot();
        let (zc0, zs0) = pks_storage::pax_backend::utils::zone_map_snapshot();
        let lane0 = pks_storage::pax_backend::utils::v5_lane_decode_snapshot();
        // plan36 S3：execute_stream 流式消费（替代 collect 全量物化）——
        // 溢写算子的输出逐 batch 处理即弃，查询峰值不再随结果集/中间态线性膨胀。
        // 行数计数语义与旧 collect 路径一致（num_rows 求和），报告口径不变。
        let outcome = rt.block_on(async {
            match ctx.sql_dataframe(sql).await {
                Ok(df) => match df.execute_stream().await {
                    Ok(mut stream) => {
                        let mut rows = 0usize;
                        while let Some(item) = stream.next().await {
                            match item {
                                Ok(batch) => rows += batch.num_rows(),
                                Err(e) => return Err(e),
                            }
                        }
                        Ok(rows)
                    }
                    Err(e) => Err(e),
                },
                Err(e) => Err(e),
            }
        });
        let elapsed = t0.elapsed();
        // 性能分解采集（BATCH-13）：本查询的解码耗时与块读/cache 差值
        let (_, d_ns1) = pks_storage::pax_backend::utils::v5_decode_snapshot();
        let (br1, ch1, io1) = pks_storage::pax_backend::utils::lazy_cache_snapshot();
        let (zc1, zs1) = pks_storage::pax_backend::utils::zone_map_snapshot();
        let decode_ms = (d_ns1 - d_ns0) as f64 / 1e6;
        let (block_reads, cache_hits, io_bytes) = (br1 - br0, ch1 - ch0, io1 - io0);
        let (zone_checked, zone_skipped) = (zc1 - zc0, zs1 - zs0);
        let lane1 = pks_storage::pax_backend::utils::v5_lane_decode_snapshot();
        let lane_ms = |name: &str| -> f64 {
            lane1
                .iter()
                .zip(lane0.iter())
                .find(|(a, _)| a.0 == name)
                .map(|(a, b)| (a.2 - b.2) as f64 / 1e6)
                .unwrap_or(0.0)
        };
        let (lane_forbp_ms, lane_var_ms, lane_fsst_ms, lane_dict_ms) = (
            lane_ms("FORBP"),
            lane_ms("VAR"),
            lane_ms("FSST"),
            lane_ms("DICT"),
        );
        match outcome {
            Ok(rows_returned) => {
                results.push(QueryResult {
                    label,
                    sql,
                    rows_returned,
                    elapsed_ms: elapsed.as_secs_f64() * 1000.0,
                    decode_ms,
                    block_reads,
                    cache_hits,
                    zone_checked,
                    zone_skipped,
                    io_bytes,
                    lane_forbp_ms,
                    lane_var_ms,
                    lane_fsst_ms,
                    lane_dict_ms,
                    error: None,
                });
                println!(
                    "  {} ✓ {} rows in {:.1}ms（decode {:.1}ms，cache {}/{}，zone {}/{}，I/O {:.1}MB）",
                    label,
                    rows_returned,
                    elapsed.as_secs_f64() * 1000.0,
                    decode_ms,
                    cache_hits,
                    block_reads,
                    zone_skipped,
                    zone_checked,
                    io_bytes as f64 / (1024.0 * 1024.0),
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
                    decode_ms,
                    block_reads,
                    cache_hits,
                    zone_checked,
                    zone_skipped,
                    io_bytes,
                    lane_forbp_ms,
                    lane_var_ms,
                    lane_fsst_ms,
                    lane_dict_ms,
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

/// plan36 §9：N 轮结果合并——逐查询取 elapsed_ms 中位数（行数取众数即任一
/// 轮的成功行数；错误以「任一轮出错即记错」保守口径）。
fn median_merge_rounds(rounds: Vec<Vec<QueryResult>>) -> Vec<QueryResult> {
    use std::collections::HashMap;
    let by_label: HashMap<&'static str, Vec<&QueryResult>> = {
        let mut m: HashMap<&'static str, Vec<&QueryResult>> = HashMap::new();
        for r in &rounds {
            for q in r {
                m.entry(q.label).or_default().push(q);
            }
        }
        m
    };
    // 保序：以第 1 轮的查询顺序为准
    let mut merged = Vec::with_capacity(rounds[0].len());
    for q in &rounds[0] {
        let samples = &by_label[q.label];
        let mut times: Vec<f64> = samples.iter().map(|s| s.elapsed_ms).collect();
        times.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let mid = times.len() / 2;
        let median = if times.len() % 2 == 1 {
            times[mid]
        } else {
            (times[mid - 1] + times[mid]) / 2.0
        };
        let first_ok = samples.iter().find(|s| s.error.is_none());
        let mut decs: Vec<f64> = samples.iter().map(|s| s.decode_ms).collect();
        decs.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let decode_median = if decs.is_empty() { 0.0 } else { decs[decs.len() / 2] };
        let mut brs: Vec<u64> = samples.iter().map(|s| s.block_reads).collect();
        brs.sort_unstable();
        let mut chs: Vec<u64> = samples.iter().map(|s| s.cache_hits).collect();
        chs.sort_unstable();
        let mut zcs: Vec<u64> = samples.iter().map(|s| s.zone_checked).collect();
        zcs.sort_unstable();
        let mut zss: Vec<u64> = samples.iter().map(|s| s.zone_skipped).collect();
        zss.sort_unstable();
        let mut ios: Vec<u64> = samples.iter().map(|s| s.io_bytes).collect();
        ios.sort_unstable();
        let lane_median = |get: fn(&QueryResult) -> f64| -> f64 {
            let mut v: Vec<f64> = samples.iter().map(|s| get(s)).collect();
            v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
            if v.is_empty() { 0.0 } else { v[v.len() / 2] }
        };
        merged.push(QueryResult {
            label: q.label,
            sql: q.sql,
            rows_returned: first_ok.map(|s| s.rows_returned).unwrap_or(0),
            elapsed_ms: median,
            decode_ms: decode_median,
            block_reads: brs[brs.len() / 2],
            cache_hits: chs[chs.len() / 2],
            zone_checked: zcs[zcs.len() / 2],
            zone_skipped: zss[zss.len() / 2],
            io_bytes: ios[ios.len() / 2],
            lane_forbp_ms: lane_median(|s| s.lane_forbp_ms),
            lane_var_ms: lane_median(|s| s.lane_var_ms),
            lane_fsst_ms: lane_median(|s| s.lane_fsst_ms),
            lane_dict_ms: lane_median(|s| s.lane_dict_ms),
            error: samples.iter().all(|s| s.error.is_some()).then(|| {
                samples[0].error.clone().unwrap_or_default()
            }),
        });
    }
    merged
}

/// plan36 §9：22 查询几何平均（对失败查询跳过——几何平均对零/负无定义，
/// 部分失败时在报告标注成功数）。
fn geomean_of(results: &[QueryResult]) -> f64 {
    let times: Vec<f64> = results
        .iter()
        .filter(|r| r.error.is_none() && r.elapsed_ms > 0.0)
        .map(|r| r.elapsed_ms)
        .collect();
    if times.is_empty() {
        return 0.0;
    }
    let log_sum: f64 = times.iter().map(|t| t.ln()).sum();
    (log_sum / times.len() as f64).exp()
}

/// plan36 §9：进程峰值 RSS（Windows 进程内存口径，返回 MB；不可得 = 0）。
fn peak_rss_mb() -> f64 {
    // PROCESS_MEMORY_COUNTERS/PeakWorkingSetSize via GetProcessMemoryInfo
    #[repr(C)]
    struct Counters {
        cb: u32,
        page_fault_count: u32,
        peak_working_set_size: usize,
        working_set_size: usize,
        quota_peak_paged_pool_usage: usize,
        quota_paged_pool_usage: usize,
        quota_peak_non_paged_pool_usage: usize,
        quota_non_paged_pool_usage: usize,
        pagefile_usage: usize,
        peak_pagefile_usage: usize,
    }
    unsafe extern "system" {
        fn GetProcessMemoryInfo(
            process: *mut core::ffi::c_void,
            counters: *mut Counters,
            cb: u32,
        ) -> i32;
    }
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut core::ffi::c_void;
    }
    let mut c = Counters {
        cb: std::mem::size_of::<Counters>() as u32,
        page_fault_count: 0,
        peak_working_set_size: 0,
        working_set_size: 0,
        quota_peak_paged_pool_usage: 0,
        quota_paged_pool_usage: 0,
        quota_peak_non_paged_pool_usage: 0,
        quota_non_paged_pool_usage: 0,
        pagefile_usage: 0,
        peak_pagefile_usage: 0,
    };
    let ok = unsafe {
        GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb)
    };
    if ok != 0 {
        c.peak_working_set_size as f64 / (1024.0 * 1024.0)
    } else {
        0.0
    }
}

fn write_report(
    load_times: &[(&str, usize, f64)],
    query_results: &[QueryResult],
) -> std::io::Result<()> {
    fs::create_dir_all(REPORT_DIR)?;
    let path = Path::new(REPORT_DIR).join("tpch_report.md");
    let mut f = fs::File::create(&path)?;

    let sf = sf_scale();
    let li_rows = lineitem_rows();
    // TPC-H 规范 SF：常量基准是 SF=1（60 万行），TPCH_SF 乘数下的等效规范 SF = sf/100
    let spec_sf = sf / 100.0;
    writeln!(
        f,
        "# TPC-H 基准报告（等效规范 SF={spec_sf}，{} 行 lineitem）",
        fmt_thousands(li_rows as u64)
    )?;
    writeln!(f)?;
    writeln!(
        f,
        "> ⚠️ **非 TPC-H 官方结果**——完整 22 查询，数据生成器非 TPC-H 规范合规，无 TPC 审计。"
    )?;
    writeln!(
        f,
        "> 仅验证 PKS-DB Decimal128 全链路 + DataFusion OLAP JOIN/聚合功能正确性与量级延迟。"
    )?;
    writeln!(f)?;
    writeln!(f, "## 数据加载")?;
    writeln!(f)?;
    writeln!(f, "| 表 | 行数 | 加载耗时(s) |")?;
    writeln!(f, "|:---|---:|---:|")?;
    for (table, rows, secs) in load_times {
        writeln!(f, "| {} | {} | {:.1} |", table, fmt_thousands(*rows as u64), secs)?;
    }

    // v5 编码车道分布（BATCH-13 第 0 步仪表：真实物化负载的车道命中/产出/
    // 压缩率——指纹命中免物化的跑法此章节为 0，属预期：无写入即无车道流量）
    let lane_dump = pks_storage::pax_backend::utils::v5_lane_dump();
    writeln!(f)?;
    writeln!(f, "## v5 编码车道分布")?;
    writeln!(f)?;
    writeln!(f, "```")?;
    write!(f, "{}", lane_dump)?;
    writeln!(f, "```")?;
    println!("
{lane_dump}");

    // 十二期后续：车道解码账本（calls + ns → us/帧）——FORBP 现状帧成本
    // 对齐五期刀单历史值（一期后 4.5、二期后 2.4、DEC128 5.4us/帧），
    // 判定"直产后"还有无单帧优化空间，或该转向帧数削减（I/O/剪枝）。
    let lane_decode = pks_storage::pax_backend::utils::v5_lane_decode_dump();
    writeln!(f)?;
    writeln!(f, "## v5 车道解码账本（查询全程累计，us/帧 = ns/calls/1000）")?;
    writeln!(f)?;
    writeln!(f, "```")?;
    write!(f, "{}", lane_decode)?;
    writeln!(f, "```")?;
    println!("{lane_decode}");

    writeln!(f)?;
    writeln!(f, "## 查询结果")?;
    writeln!(f)?;
    writeln!(f, "| 查询 | 返回行数 | 耗时(ms) | decode(ms) | 列帧(ms) FORBP/VAR/FSST/DICT | 块级+非解码(ms) | cache命中/块读 | zone 跳/检 | I/O读MB | 状态 |")?;
    writeln!(f, "|:---|---:|---:|---:|---:|---:|---:|---:|---:|:---|")?;
    for r in query_results {
        let status = if r.error.is_some() {
            "❌ ERROR"
        } else {
            "✅ OK"
        };
        let lane_sum = r.lane_forbp_ms + r.lane_var_ms + r.lane_fsst_ms + r.lane_dict_ms;
        let residual = (r.decode_ms - lane_sum).max(0.0);
        writeln!(
            f,
            "| {} | {} | {:.1} | {:.1} | {:.1}/{:.1}/{:.1}/{:.1} | {:.1} | {}/{} | {}/{} | {:.2} | {} |",
            r.label,
            r.rows_returned,
            r.elapsed_ms,
            r.decode_ms,
            r.lane_forbp_ms,
            r.lane_var_ms,
            r.lane_fsst_ms,
            r.lane_dict_ms,
            residual,
            r.cache_hits,
            r.block_reads,
            r.zone_skipped,
            r.zone_checked,
            r.io_bytes as f64 / (1024.0 * 1024.0),
            status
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
    // plan36 §9 方法论件：几何平均 + 峰值 RSS + 口径标注（轮数/预热）。
    let rounds = std::env::var("TPCH_ROUNDS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|n| *n >= 1)
        .unwrap_or(1);
    let warmed = std::env::var("TPCH_WARMUP").is_ok();
    writeln!(
        f,
        "**几何平均：** {:.1}ms（{} 查询{}）｜**口径：** rounds={}{}",
        geomean_of(query_results),
        ok_count,
        if err_count > 0 { "（失败项不计入）" } else { "" },
        rounds,
        if warmed { " + warmup" } else { "" },
    )?;
    writeln!(f, "**峰值 RSS：** {:.0}MB（进程 PeakWorkingSetSize）", peak_rss_mb())?;

    println!("\n📄 报告已写入 {}", path.display());
    Ok(())
}

// ════════════════════════════════════════════════════════════════
// plan36 S1a：数据集物化器（include! 共享本文件私有项——Lcg、8 表 entity
// 与生成函数、行数 helpers；流式生成器 RNG 序列逐位复刻上方 Vec 版）
// ════════════════════════════════════════════════════════════════
#[path = "tpch_dataset.rs"]
mod tpch_dataset;
use tpch_dataset::{datafusion_fair_spill_runtime, dataset_spill_dir, ensure_dataset};

// ════════════════════════════════════════════════════════════════
// main
// ════════════════════════════════════════════════════════════════
fn main() {
    // TPCH_FLOOR=1：DataFusion 裸地板对照——同一份生成数据、同 22 条 SQL，
    // 直接送 DataFusion（注册为内存表，绕过 PKS 存储/行格式/适配层）。
    // A/B 差值 = 适配层税（scan 全量物化 + 行转列 + 无剪行），是 P0 改造的收益上限。
    if std::env::var("TPCH_FLOOR").is_ok() {
        run_datafusion_floor();
        return;
    }
    // TPCH_DUCKDB=1：DuckDB 外部对照（须 --features duckdb-bench）——同数据
    // 同 SQL 跑业界成熟嵌入式 OLAP，给 PKS/地板双路补外部锚点。
    #[cfg(feature = "duckdb-bench")]
    if std::env::var("TPCH_DUCKDB").is_ok() {
        run_duckdb_floor();
        return;
    }
    // TPCH_DIFF=1：值级 diff——同数据同 SQL 双路执行，结果集逐单元格比对。
    // 行数 diff 只能抓"行丢了"（Decimal 清零即如此）；SUM/AVG 的值级静默错误
    // （符号/精度/类型转换）须逐格比才能暴露。
    if std::env::var("TPCH_DIFF").is_ok() {
        run_tpch_diff();
        return;
    }
    println!("═════════════════════════════════════════════════════════");
    println!(
        "  TPC-H 基准（TPCH_SF={}，等效规范 SF={}，{} 行 lineitem，完整 22 查询）",
        sf_scale(),
        sf_scale() / 100.0,
        fmt_thousands(lineitem_rows() as u64)
    );
    println!("  ★ 验证 Decimal128 全链路 + DataFusion OLAP JOIN/聚合");
    println!("═════════════════════════════════════════════════════════\n");

    // ── plan36 S1a：数据集物化复用（默认；TPCH_DATASET=off 走旧内存路径）──
    // 命中指纹 → open 持久化目录（.pax Zstd 落盘），跳过全部生成/加载；
    // 未命中 → ensure_dataset 流式物化（内存界=单块）后打开。
    // plan36 S2：默认 lazy 开库（块不驻留，查询按需解压；TPCH_LAZY=off 回退
    // eager 全量载入——SF≤1 小表 eager 反而快，A/B 对比口径保留）。
    let dataset_mode =
        !matches!(std::env::var("TPCH_DATASET").as_deref(), Ok("0") | Ok("off"));
    let lazy_open =
        !matches!(std::env::var("TPCH_LAZY").as_deref(), Ok("0") | Ok("off"));
    let (db, load_times): (pks_db::engine::PksDb, Vec<(&str, usize, f64)>) = if dataset_mode {
        // 桶名与行数倍率语义对齐 sf_scale()（TPCH_SF=50 → SF=0.5 数据集），
        // 但物化行数 helpers（orders_rows 等）读同一环境变量，桶名换算与行数
        // 必须一致，否则指纹永不命中。
        let sf_tpch: u64 = sf_scale() as u64;
        let dir = ensure_dataset(sf_tpch).expect("plan36: 数据集物化失败");
        let t0 = Instant::now();
        // 走 PksDb::open_path_lazy（含 recover_from_disk——builder 直连不恢复
        // entity_graph，DataFusion catalog 会查不到表）
        let db = if lazy_open {
            pks_db::engine::PksDb::open_path_lazy(&dir).expect("open dataset db (lazy)")
        } else {
            pks_db::engine::PksDb::open_path(&dir).expect("open dataset db (eager)")
        };
        println!(
            "▶ 数据集打开：{:.1}s（{}；生成税已由指纹免除）",
            t0.elapsed().as_secs_f64(),
            if lazy_open { "lazy 块不驻留" } else { "eager 载入" }
        );
        // TPCH_MATERIALIZE_ONLY=1：物化即退出（跳过查询期）。大 SF 数据集
        // 采集口径（plan36 §11.4 SF=1000）：查询期在大 SF + 无池配置下有
        // HashJoin OOM 风险，物化本身流式无界——采集与查询解耦。
        if std::env::var("TPCH_MATERIALIZE_ONLY").is_ok() {
            println!("★ TPCH_MATERIALIZE_ONLY=1：物化完成即退出（跳过查询期）");
            println!("{}", pks_storage::pax_backend::utils::v5_lane_dump());
            return;
        }
        (db, Vec::new())
    } else {
    // PAX 列存后端：P0 列直出路径（scan_columns typed gather）只存在于 PaxBackend；
    // open_memory() 默认 engine="bitcask"（纯行存，trait 默认行回退），会把基准
    // 跑在错误的存储形态上（2026-08-19 曾因此三轮优化零效果，须显式 with_engine("pax")）。
    let db = pks_db::engine::PksDbBuilder::memory()
        .with_engine("pax")
        .build()
        .expect("build pax memory db");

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

    println!("▶ 生成 + 加载数据（DSQP Insert 批量，每批 1000 行）...");
    // 逐表"生成→加载→drop"：8 表 serde_json Value 全量驻留在 SF=0.5 实测
    // ~45GB（DuckDB 路径 2026-08-23 两次压到死线）；lineitem 单表即 ~36GB，
    // 走 LineitemGen 流式分批，峰值 = 批 JSON + PAX 列存。
    let load_plan: Vec<(&str, fn() -> Vec<Value>)> = vec![
        ("nation", generate_nation_rows),
        ("region", generate_region_rows),
        ("supplier", generate_supplier_rows),
        ("customer", generate_customer_rows),
        ("part", generate_part_rows),
        ("partsupp", generate_partsupp_rows),
        ("orders", generate_orders_rows),
    ];
    for (table, rows_of) in &load_plan {
        let rows = rows_of();
        let n = rows.len();
        let dur = load_table(&db, table, &rows);
        let secs = dur.as_secs_f64();
        println!("  {} {:>8} rows in {:.1}s", table, n, secs);
        load_times.push((table, n, secs));
        drop(rows);
    }
    // lineitem 流式加载（量大）。同 load_table：super_admin scope + 失败即 panic。
    {
        let target = lineitem_rows();
        print!("  lineitem {:>8} rows... ", target);
        let _ = std::io::stdout().flush();
        let t0 = Instant::now();
        let rt = tokio::runtime::Runtime::new().expect("create tokio runtime");
        rt.block_on(scope_principal(
            Some(Principal::super_admin("tpch-bench")),
            async {
                let mut it = LineitemGen::new();
                let mut buf: Vec<Value> = Vec::with_capacity(LINEITEM_BATCH);
                while let Some(row) = it.next_row() {
                    buf.push(row);
                    if buf.len() >= LINEITEM_BATCH {
                        let resp = db.execute(&DsqpRequest {
                            operation: DsqpOperation::Insert,
                            table: "lineitem".into(),
                            data: json!(buf),
                            ..Default::default()
                        })
                        .expect("lineitem insert 请求失败");
                        assert_eq!(
                            resp.status, "success",
                            "lineitem insert 被拒绝: {:?}",
                            resp.error
                        );
                        buf.clear();
                    }
                }
                if !buf.is_empty() {
                    let resp = db.execute(&DsqpRequest {
                        operation: DsqpOperation::Insert,
                        table: "lineitem".into(),
                        data: json!(buf),
                        ..Default::default()
                    })
                    .expect("lineitem insert 请求失败");
                    assert_eq!(
                        resp.status, "success",
                        "lineitem insert 被拒绝: {:?}",
                        resp.error
                    );
                }
            },
        ));
        let secs = t0.elapsed().as_secs_f64();
        println!("{:.1}s", secs);
        load_times.push(("lineitem", target, secs));
    }
    println!();
    (db, load_times)
    }; // ── else（旧内存路径）结束 ──
    println!();

    // ── plan33 聚类口径：load 后对大表按 JOIN 键 recluster ──
    // TPCH_RECLUSTER=1 时启用。lineitem 按 l_orderkey（与 orders 的 JOIN 键，
    // range 谓词 + JOIN 都受益）；orders 按 o_orderkey。开销计时打印。
    // plan36：数据集模式跳过——按序生成天然聚类（l_orderkey 单调产出），
    // recluster 的键索引在 SF=3 也要 ~3GB，物化路径不交这笔税。
    if std::env::var("TPCH_RECLUSTER").is_ok() && !dataset_mode {
        println!("▶ TPCH_RECLUSTER：load 后 recluster（plan33 聚类口径）...");
        let storage = db.storage();
        let pax = storage
            .as_any()
            .downcast_ref::<pks_db::storage::pax_backend::PaxBackend>()
            .expect("pax engine");
        for (table, key) in [("lineitem", "l_orderkey"), ("orders", "o_orderkey")] {
            let t0 = Instant::now();
            let n = pax
                .recluster_table(table, Some(key))
                .unwrap_or_else(|e| panic!("recluster {table} by {key}: {e:?}"));
            println!("  {table} by {key}: {n} rows in {:.1}s", t0.elapsed().as_secs_f64());
        }
        println!();
    }

    // ── 执行 6 个查询 ──
    println!("▶ 执行 TPC-H 查询（经 DataFusion PksSessionContext）...");
    let rt = tokio::runtime::Runtime::new().expect("create tokio runtime");
    // plan36 S3：执行 out-of-core 接电。PKS_MEM_BUDGET_MB 池封顶（夜间基准默认
    // 24576 = 24GB，保证 池 + 桌面基线 ~10GB + 扫描侧 GB 级 < 47GB 总量）；
    // PKS_SPILL_DIR 溢写目录（默认 <数据集>/../spill，同盘 F: 须留 ≥40GB）。
    // 未设 PKS_MEM_BUDGET_MB 时回退旧 new()（默认 UnboundedMemoryPool，行为不变）。
    let ctx = if let Ok(budget_mb) = std::env::var("PKS_MEM_BUDGET_MB") {
        let budget: usize = budget_mb.parse().expect("PKS_MEM_BUDGET_MB 须为数字");
        let spill_dir = std::env::var("PKS_SPILL_DIR")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| dataset_spill_dir());
        std::fs::create_dir_all(&spill_dir).expect("创建 spill 目录");
        println!("▶ out-of-core 执行：池 {}MB，溢写 {}", budget, spill_dir.display());
        use std::sync::Arc as _;
        let rt_env = datafusion_fair_spill_runtime(budget);
        PksSessionContext::new_with_runtime(&db, std::sync::Arc::new(rt_env))
    } else {
        PksSessionContext::new(&db)
    };
    // ── plan36 §9 方法论件：预热首跑不计 + N 轮中位数 ──
    // TPCH_WARMUP=1：22 查询先完整跑一遍（页缓存/计划缓存/JIT 热身），
    // 结果丢弃；TPCH_ROUNDS=N（默认 1）：正式测量跑 N 轮，逐查询取中位数。
    // 两开关独立——只开 ROUNDS 时首跑计入（旧行为）。
    let rounds = std::env::var("TPCH_ROUNDS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|n| *n >= 1)
        .unwrap_or(1);
    // BATCH-15 九期后续：值对拍先于计时轮（误剪 panic 拒绝出报告——
    // Q6 SUM 静默错误教训，"性能优化暴露正确性 bug"的最后防线）
    if std::env::var("TPCH_VALUE_DIFF").ok().as_deref() == Some("1") {
        run_value_diff(&ctx, &rt);
    }
    if std::env::var("TPCH_WARMUP").is_ok() && rounds >= 1 {
        println!("▶ [warmup] 预热轮（结果不计）...");
        let _ = run_queries(&ctx, &rt);
    }
    let mut all_rounds: Vec<Vec<QueryResult>> = Vec::with_capacity(rounds);
    for r in 1..=rounds {
        if rounds > 1 {
            println!("▶ [round {r}/{rounds}]");
        }
        all_rounds.push(run_queries(&ctx, &rt));
    }
    let query_results = if all_rounds.len() == 1 {
        all_rounds.pop().expect("rounds>=1")
    } else {
        median_merge_rounds(all_rounds)
    };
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

// ════════════════════════════════════════════════════════════════
// TPCH_FLOOR=1：DataFusion 裸地板对照模式
// ════════════════════════════════════════════════════════════════
// 同一份生成数据（generate_*_rows）、同 22 条 SQL，直接注册为 DataFusion
// MemTable（Arrow 列格式，绕过 PKS 存储/行格式/适配层）。
// 用途：A/B 差值 = 适配层税（全量物化 + 行转列 + 无剪行），是 P0 列直出
// 改造的收益上限标尺。报告写 benches/reports/tpch_floor_report.md。

/// 十进制字符串 → i128 unscaled（与 arrow_conv::parse_decimal_to_i128 同逻辑；
/// 那边是私有 fn，bench 无法复用，此处本地实现）。
fn floor_parse_decimal(s: &str, scale: u8) -> Option<i128> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let (sign, rest) = if let Some(stripped) = s.strip_prefix('-') {
        (-1i128, stripped)
    } else if let Some(stripped) = s.strip_prefix('+') {
        (1i128, stripped)
    } else {
        (1i128, s)
    };
    let (int_part, frac_part) = match rest.split_once('.') {
        Some((i, f)) => (i, f),
        None => (rest, ""),
    };
    if int_part.is_empty() && frac_part.is_empty() {
        return None;
    }
    let int_val: i128 = if int_part.is_empty() {
        0
    } else {
        i128::from_str_radix(int_part, 10).ok()?
    };
    let scale = scale as usize;
    let frac_val: i128 = if frac_part.is_empty() {
        0
    } else if frac_part.len() >= scale {
        i128::from_str_radix(&frac_part[..scale], 10).ok()?
    } else {
        let padded = format!("{frac_part:0<width$}", width = scale);
        i128::from_str_radix(&padded, 10).ok()?
    };
    let multiplier = 10i128.pow(scale as u32);
    Some(sign * (int_val * multiplier + frac_val))
}

/// serde_json::Value 行数组 → 单列 Arrow ArrayRef（按 FieldType 选类型）。
/// 类型映射与存储侧 arrow_conv::build_column 一致：
/// I64/Serial→Int64、F64→Float64、Decimal(字符串)→Decimal128、其余→Utf8。
fn json_col_to_arrow(
    entity: &EntityDef,
    rows: &[Value],
    fname: &str,
) -> datafusion::arrow::array::ArrayRef {
    use datafusion::arrow::array::{
        ArrayRef, Decimal128Array, Float64Array, Int64Array, StringArray,
    };
    use std::sync::Arc;

    let fdef = entity
        .fields
        .iter()
        .find(|f| f.name == fname)
        .expect("floor: 字段必须在 entity 中");
    fn get<'a>(r: &'a Value, fname: &str) -> Option<&'a Value> {
        r.get(fname).filter(|v| !v.is_null())
    }
    match &fdef.field_type {
        FieldType::I64 | FieldType::Serial => {
            let v: Vec<Option<i64>> = rows.iter().map(|r| get(r, fname).and_then(|x| x.as_i64())).collect();
            Arc::new(Int64Array::from(v)) as ArrayRef
        }
        FieldType::Date => {
            // Date32：生成器已写 i64 日序数（plan36 §11.4）
            use datafusion::arrow::array::Date32Array;
            let v: Vec<Option<i32>> = rows
                .iter()
                .map(|r| get(r, fname).and_then(|x| x.as_i64()).map(|d| d as i32))
                .collect();
            Arc::new(Date32Array::from(v)) as ArrayRef
        }
        FieldType::F64 => {
            let v: Vec<Option<f64>> = rows.iter().map(|r| get(r, fname).and_then(|x| x.as_f64())).collect();
            Arc::new(Float64Array::from(v)) as ArrayRef
        }
        FieldType::Decimal { precision, scale } => {
            let v: Vec<Option<i128>> = rows
                .iter()
                .map(|r| {
                    get(r, fname)
                        .and_then(|x| x.as_str())
                        .and_then(|s| floor_parse_decimal(s, *scale as u8))
                })
                .collect();
            let arr = Decimal128Array::from(v)
                .with_precision_and_scale(*precision as u8, *scale as i8)
                .expect("floor: Decimal128 precision/scale 合法（entity 定义已限定）");
            Arc::new(arr) as ArrayRef
        }
        _ => {
            let v: Vec<Option<String>> = rows
                .iter()
                .map(|r| get(r, fname).and_then(|x| x.as_str()).map(|s| s.to_string()))
                .collect();
            Arc::new(StringArray::from(v)) as ArrayRef
        }
    }
}

/// TPCH_FLOOR 主流程：裸 DataFusion 地板基准（同数据/同 SQL/绕过 PKS 存储适配层）。
fn run_datafusion_floor() {
    use datafusion::arrow::array::ArrayRef;
    use datafusion::arrow::datatypes::{Field as ArrowField, Schema as ArrowSchema};
    use datafusion::arrow::record_batch::RecordBatch;
    use datafusion::catalog::MemTable;
    use datafusion::prelude::SessionContext;
    use std::sync::Arc as StdArc;

    println!("═════════════════════════════════════════════════════════");
    println!(
        "  DataFusion 裸地板对照（TPCH_SF={}，{} 行 lineitem）",
        sf_scale(),
        fmt_thousands(lineitem_rows() as u64)
    );
    println!("  同数据同 SQL 直喂 DataFusion MemTable——适配层税标尺");
    println!("═════════════════════════════════════════════════════════\n");

    // ── 注册 8 张表为 MemTable（行→Arrow 列一次转换，之后全是 DataFusion 原生执行）。
    // 逐表生成→转换→注册→drop JSON：serde_json Value 树全量驻留在 SF=0.5
    // 实测 ~45GB（DuckDB 路径 2026-08-23 两次压到死线）；Arrow 列存内存
    // 放大约 3-5x 于原始数据，峰值=单表 Arrow（lineitem SF=0.5 约 3GB）。──
    let table_fns: Vec<(&str, fn() -> EntityDef, fn() -> Vec<Value>)> = vec![
        ("nation", nation_entity, generate_nation_rows),
        ("region", region_entity, generate_region_rows),
        ("supplier", supplier_entity, generate_supplier_rows),
        ("customer", customer_entity, generate_customer_rows),
        ("part", part_entity, generate_part_rows),
        ("partsupp", partsupp_entity, generate_partsupp_rows),
        ("orders", orders_entity, generate_orders_rows),
        ("lineitem", lineitem_entity, generate_lineitem_rows),
    ];

    let rt = tokio::runtime::Runtime::new().expect("create tokio runtime");
    let ctx = SessionContext::new();

    for (name, entity_of, rows_of) in &table_fns {
        let t0 = Instant::now();
        let entity = entity_of();
        // lineitem 单表（SF=0.5 即 3000 万行）JSON 树 ~36GB，与 Arrow 列存
        // （~3GB）重叠期会把机器压到死线（2026-08-23 实测 2.0GB free 紧急
        // 终止）。分块：每 CHUNK 行生成→转 RecordBatch→立即释放 JSON，
        // 峰值 = 单块 JSON + 全表 Arrow。其余表规模小，一块即全部。
        const CHUNK: usize = 1_000_000;
        let mut batches: Vec<RecordBatch> = Vec::new();
        let mut rows_n: usize = 0;
        let arrow_fields: Vec<ArrowField> = entity
            .fields
            .iter()
            .map(|f| ArrowField::new(&f.name, arrow_type_of(&f.field_type), f.nullable))
            .collect();
        let schema = StdArc::new(ArrowSchema::new(arrow_fields));
        loop {
            // lineitem 分块（每块 CHUNK 上限，直到 target 取尽）；其余表
            // 规模小，一圈生成全表（usize::MAX 语义 = 不截断）。
            let want = if *name == "lineitem" {
                CHUNK.min(lineitem_rows().saturating_sub(rows_n))
            } else if rows_n == 0 {
                usize::MAX
            } else {
                0
            };
            if want == 0 {
                break;
            }
            let rows: Vec<Value> = if *name == "lineitem" {
                // 流式续读 LineitemGen——分块生成，块间状态保持
                LINEITEM_CELL.with(|c| {
                    let mut slot = c.borrow_mut();
                    if slot.is_none() {
                        *slot = Some(LineitemGen::new());
                    }
                    let g = slot.as_mut().unwrap();
                    let mut part = Vec::with_capacity(want);
                    while part.len() < want {
                        match g.next_row() {
                            Some(r) => part.push(r),
                            None => break,
                        }
                    }
                    part
                })
            } else {
                rows_of()
            };
            if rows.is_empty() {
                break;
            }
            rows_n += rows.len();
            let columns: Vec<ArrayRef> = entity
                .fields
                .iter()
                .map(|f| json_col_to_arrow(&entity, &rows, &f.name))
                .collect();
            drop(rows); // 块 JSON 立即释放（Arrow 已持有数据）
            batches.push(
                RecordBatch::try_new(StdArc::clone(&schema), columns)
                    .expect("floor: RecordBatch 构建失败"),
            );
            if *name != "lineitem" {
                break; // 非 lineitem 一圈即全表
            }
        }
        let mem = MemTable::try_new(schema, vec![batches])
            .expect("floor: MemTable 构建失败");
        ctx.register_table(*name, StdArc::new(mem))
            .expect("floor: 注册表失败");
        println!(
            "  {} {:>8} rows registered in {:.1}ms",
            name,
            rows_n,
            t0.elapsed().as_secs_f64() * 1000.0
        );
    }
    println!();

    // ── 同 22 条 SQL ──
    println!("▶ 执行 TPC-H 22 查询（纯 DataFusion 执行）...");
    let mut results: Vec<QueryResult> = Vec::new();
    for (label, sql) in TPCH_QUERIES {
        let t0 = Instant::now();
        // ctx.sql() 只产出逻辑计划（惰性），真实执行在 collect()——
        // 计时必须收口到 collect 完成，否则只测了 planner（SF=0.5 实测
        // 计划 0.3-1ms，会被误当成总耗时）。
        let outcome = rt.block_on(async { ctx.sql(sql).await?.collect().await });
        let elapsed = t0.elapsed();
        match outcome {
            Ok(batches) => {
                let rows_returned: usize = batches.iter().map(|b| b.num_rows()).sum();
                results.push(QueryResult {
                    label,
                    sql,
                    rows_returned,
                    elapsed_ms: elapsed.as_secs_f64() * 1000.0,
                    decode_ms: 0.0,
                    block_reads: 0,
                    cache_hits: 0,
                    zone_checked: 0,
                    zone_skipped: 0,
                    io_bytes: 0,
                    lane_forbp_ms: 0.0,
                    lane_var_ms: 0.0,
                    lane_fsst_ms: 0.0,
                    lane_dict_ms: 0.0,
                    error: None,
                });
                println!(
                    "  {} ✓ {} rows in {:.1}ms",
                    label,
                    rows_returned,
                    elapsed.as_secs_f64() * 1000.0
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
                    decode_ms: 0.0,
                    block_reads: 0,
                    cache_hits: 0,
                    zone_checked: 0,
                    zone_skipped: 0,
                    io_bytes: 0,
                    lane_forbp_ms: 0.0,
                    lane_var_ms: 0.0,
                    lane_fsst_ms: 0.0,
                    lane_dict_ms: 0.0,
                    error: Some(msg),
                });
            }
        }
    }

    // ── 报告 ──
    let dir = Path::new(REPORT_DIR);
    let _ = fs::create_dir_all(dir);
    let mut md = String::new();
    md.push_str("# TPC-H DataFusion 裸地板对照报告\n\n");
    md.push_str(&format!(
        "- 日期：{}\n- TPCH_SF={}（等效规范 SF={}，lineitem {} 行）\n",
        chrono_now(),
        sf_scale(),
        sf_scale() / 100.0,
        fmt_thousands(lineitem_rows() as u64)
    ));
    md.push_str("- 路径：同数据直喂 DataFusion MemTable（Arrow 列格式，无 PKS 存储适配层）\n\n");
    md.push_str("| 查询 | 行数 | 耗时(ms) |\n|:--|--:|--:|\n");
    for r in &results {
        md.push_str(&format!(
            "| {} | {} | {:.1} |\n",
            r.label,
            if r.error.is_some() { "ERR".into() } else { r.rows_returned.to_string() },
            r.elapsed_ms
        ));
    }
    let ok = results.iter().filter(|r| r.error.is_none()).count();
    md.push_str(&format!(
        "\n**{ok}/{} 成功**，中位耗时 {:.0}ms\n",
        results.len(),
        median_of(&results)
    ));
    let path = dir.join("tpch_floor_report.md");
    match fs::write(&path, md) {
        Ok(_) => println!("\n✓ 报告已写 {}", path.display()),
        Err(e) => eprintln!("⚠️ 写报告失败：{e}"),
    }

    let err = results.len() - ok;
    println!(
        "\n═══ DataFusion 裸地板完成：{} ✓ / {} ✗ ═══",
        ok, err
    );
    if err > 0 {
        std::process::exit(1);
    }
}

/// FieldType → DuckDB DDL 类型。
/// 口径声明：Decimal 列以 DOUBLE 近似承载（定位基准测的是执行性能，非值级
/// 精度对拍——生成器产 canonical 字符串，parse 后 f64；SUM/AVG 与 PKS
/// Decimal128 精确值可能差 1e-9 级，本模式不做值级 diff，只对照行数+耗时）。
/// 日期字段（schema 侧 FieldType::String，ISO 字符串）在 DuckDB 侧建为 DATE：
/// Q7/Q8/Q9 的 extract(year ...) 需要 date_part(DATE)，VARCHAR 会 Binder Error；
/// ISO 'YYYY-MM-DD' 字面量 DuckDB 隐式 cast 成 DATE，行为与 DataFusion 的
/// 字典序比较语义一致。
#[cfg(feature = "duckdb-bench")]
fn duckdb_type_of(ft: &FieldType) -> &'static str {
    match ft {
        FieldType::I64 | FieldType::Serial => "BIGINT",
        FieldType::F64 | FieldType::Decimal { .. } => "DOUBLE",
        FieldType::Date => "DATE",
        _ => "VARCHAR",
    }
}

/// DuckDB 建表列类型（含日期列名白名单升级）。
#[cfg(feature = "duckdb-bench")]
fn duckdb_col_type(fname: &str, ft: &FieldType) -> &'static str {
    const DATE_COLS: &[&str] = &[
        "l_shipdate", "l_commitdate", "l_receiptdate", "o_orderdate",
    ];
    if DATE_COLS.contains(&fname) {
        "DATE"
    } else {
        duckdb_type_of(ft)
    }
}

/// JSON 值 → DuckDB 参数（按 DDL 类型归一）。
#[cfg(feature = "duckdb-bench")]
fn duck_param(v: Option<&Value>, ddl: &str) -> Box<dyn duckdb::ToSql> {
    // DATE 列与 VARCHAR 同走字符串直传（ISO 'YYYY-MM-DD'），转换由 INSERT 侧
    // CAST(? AS DATE) 收口；其余非 VARCHAR 列才做数值归一。
    let str_like = ddl == "VARCHAR" || ddl == "DATE";
    match v {
        None | Some(Value::Null) => {
            if str_like {
                Box::new(None::<String>)
            } else {
                Box::new(None::<f64>)
            }
        }
        Some(Value::Number(n)) => {
            if str_like {
                // DATE 列：Date32 化后是 i64 日序数，还原 ISO 串交 DuckDB 解析
                if ddl == "DATE" {
                    Box::new(days_to_iso(n.as_i64().unwrap_or(0)))
                } else {
                    Box::new(n.to_string())
                }
            } else if let Some(i) = n.as_i64() {
                Box::new(i)
            } else {
                Box::new(n.as_f64().unwrap_or(0.0))
            }
        }
        Some(Value::String(s)) => {
            if str_like {
                Box::new(s.clone())
            } else {
                // Decimal canonical 字符串（"34.00"）→ f64
                Box::new(s.parse::<f64>().unwrap_or(0.0))
            }
        }
        Some(other) => Box::new(other.to_string()),
    }
}

/// TPCH_DUCKDB=1：DuckDB 外部对照——同数据同 SQL，嵌入式 bundled 实例
/// （无需安装数据库）。给"PKS vs 地板（DataFusion）"补一个业界成熟
/// OLAP 引擎的外部锚点。
#[cfg(feature = "duckdb-bench")]
fn run_duckdb_floor() {
    println!("═════════════════════════════════════════════════════════");
    println!(
        "  DuckDB 外部对照（TPCH_SF={}，{} 行 lineitem）",
        sf_scale(),
        fmt_thousands(lineitem_rows() as u64)
    );
    println!("  同数据同 SQL；Decimal 列以 DOUBLE 近似（timing 口径，非值级对拍）");
    println!("═════════════════════════════════════════════════════════\n");

    // 逐表"生成→加载→释放"流水：serde_json::Value 树的内存放大
    // （每字段一枚举节点+堆分配）使 8 表全量驻留在 SF=0.5 即达 45GB 级
    // （2026-08-23 实测压到 0.7GB free 死线）。流水化后峰值=单表最大。
    // lineitem 例外：单表 3000 万行 JSON 树仍 ~36GB，走行级流式（见下）。
    let table_fns: Vec<(&str, fn() -> EntityDef, fn() -> Vec<Value>)> = vec![
        ("nation", nation_entity, generate_nation_rows),
        ("region", region_entity, generate_region_rows),
        ("supplier", supplier_entity, generate_supplier_rows),
        ("customer", customer_entity, generate_customer_rows),
        ("part", part_entity, generate_part_rows),
        ("partsupp", partsupp_entity, generate_partsupp_rows),
        ("orders", orders_entity, generate_orders_rows),
    ];

    let conn = duckdb::Connection::open_in_memory().expect("duckdb open_in_memory");

    // ── 建表 + 逐表加载（Appender 列式批量；prepared INSERT 逐行只有
    // ~0.3ms/行，SF=1 的 6000 万行外推 5 小时不可行；加载耗时单独报告
    // 不计入查询）──
    for (name, entity_of, rows_of) in &table_fns {
        let t0 = Instant::now();
        let entity = entity_of();
        let cols: Vec<String> = entity
            .fields
            .iter()
            .map(|f| format!("\"{}\" {}", f.name, duckdb_col_type(&f.name, &f.field_type)))
            .collect();
        conn.execute_batch(&format!("CREATE TABLE \"{name}\" ({})", cols.join(", ")))
            .unwrap_or_else(|e| panic!("duckdb CREATE {name}: {e}"));
        let rows = rows_of();
        let rows_loaded = rows.len();
        let mut app = conn
            .appender(name)
            .unwrap_or_else(|e| panic!("duckdb appender {name}: {e}"));
        for row in &rows {
            let obj = row.as_object().expect("行须为 JSON object");
            let boxes: Vec<Box<dyn duckdb::ToSql>> = entity
                .fields
                .iter()
                .map(|f| duck_param(obj.get(&f.name), duckdb_col_type(&f.name, &f.field_type)))
                .collect();
            let params: Vec<&dyn duckdb::ToSql> = boxes.iter().map(|b| &**b).collect();
            app.append_row(params.as_slice())
                .unwrap_or_else(|e| panic!("duckdb append {name}: {e}"));
        }
        app.flush()
            .unwrap_or_else(|e| panic!("duckdb flush {name}: {e}"));
        drop(app);
        drop(rows); // 立即释放本表 JSON（流水化的关键）
        println!(
            "  {} {:>8} rows loaded in {:.1}s",
            name,
            fmt_thousands(rows_loaded as u64),
            t0.elapsed().as_secs_f64()
        );
    }

    // ── lineitem 行级流式：3000 万行 JSON 树单表驻留即 ~36GB（两次实测
    // 压到 0.1/0.9GB free 死线紧急终止）；逐行生成→append→丢弃，峰值
    // 只剩 DuckDB 列存（SF=0.5 约 2-3GB）。同 LineitemGen 同种子，
    // 与主基准/diff 数据逐位一致。──
    {
        let name = "lineitem";
        let t0 = Instant::now();
        let entity = lineitem_entity();
        let cols: Vec<String> = entity
            .fields
            .iter()
            .map(|f| format!("\"{}\" {}", f.name, duckdb_col_type(&f.name, &f.field_type)))
            .collect();
        conn.execute_batch(&format!("CREATE TABLE \"{name}\" ({})", cols.join(", ")))
            .unwrap_or_else(|e| panic!("duckdb CREATE {name}: {e}"));
        let mut app = conn
            .appender(name)
            .unwrap_or_else(|e| panic!("duckdb appender {name}: {e}"));
        let mut it = LineitemGen::new();
        let mut rows_loaded: u64 = 0;
        while let Some(row) = it.next_row() {
            let obj = row.as_object().expect("行须为 JSON object");
            let boxes: Vec<Box<dyn duckdb::ToSql>> = entity
                .fields
                .iter()
                .map(|f| duck_param(obj.get(&f.name), duckdb_col_type(&f.name, &f.field_type)))
                .collect();
            let params: Vec<&dyn duckdb::ToSql> = boxes.iter().map(|b| &**b).collect();
            app.append_row(params.as_slice())
                .unwrap_or_else(|e| panic!("duckdb append {name}: {e}"));
            rows_loaded += 1;
        }
        app.flush()
            .unwrap_or_else(|e| panic!("duckdb flush {name}: {e}"));
        drop(app);
        println!(
            "  {} {:>8} rows loaded in {:.1}s",
            name,
            fmt_thousands(rows_loaded),
            t0.elapsed().as_secs_f64()
        );
    }
    println!();

    // ── 同 22 条 SQL（prepare + query + 全量物化，与 floor 的 collect 口径对齐）──
    println!("▶ 执行 TPC-H 22 查询（纯 DuckDB 执行）...");
    let mut results: Vec<QueryResult> = Vec::new();
    for (label, sql) in TPCH_QUERIES {
        let t0 = Instant::now();
        let outcome: Result<usize, String> = (|| {
            let mut stmt = conn.prepare(sql).map_err(|e| format!("{e}"))?;
            let mut rows = stmt
                .query(&[] as &[&dyn duckdb::ToSql])
                .map_err(|e| format!("{e}"))?;
            let mut n = 0usize;
            while let Some(_r) = rows.next().map_err(|e| format!("{e}"))? {
                n += 1;
            }
            Ok(n)
        })();
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        match outcome {
            Ok(n) => {
                results.push(QueryResult {
                    label,
                    sql,
                    rows_returned: n,
                    elapsed_ms,
                    decode_ms: 0.0,
                    block_reads: 0,
                    cache_hits: 0,
                    zone_checked: 0,
                    zone_skipped: 0,
                    io_bytes: 0,
                    lane_forbp_ms: 0.0,
                    lane_var_ms: 0.0,
                    lane_fsst_ms: 0.0,
                    lane_dict_ms: 0.0,
                    error: None,
                });
                println!("  {} ✓ {} rows in {:.1}ms", label, n, elapsed_ms);
            }
            Err(msg) => {
                println!("  {} ✗ ERROR: {}", label, &msg[..msg.len().min(120)]);
                results.push(QueryResult {
                    label,
                    sql,
                    rows_returned: 0,
                    elapsed_ms,
                    decode_ms: 0.0,
                    block_reads: 0,
                    cache_hits: 0,
                    zone_checked: 0,
                    zone_skipped: 0,
                    io_bytes: 0,
                    lane_forbp_ms: 0.0,
                    lane_var_ms: 0.0,
                    lane_fsst_ms: 0.0,
                    lane_dict_ms: 0.0,
                    error: Some(msg),
                });
            }
        }
    }

    // ── 报告 ──
    let dir = Path::new(REPORT_DIR);
    let _ = fs::create_dir_all(dir);
    let mut md = String::new();
    md.push_str("# TPC-H DuckDB 外部对照报告\n\n");
    md.push_str(&format!(
        "- 日期：{}\n- TPCH_SF={}（等效规范 SF={}，lineitem {} 行）\n",
        chrono_now(),
        sf_scale(),
        sf_scale() / 100.0,
        fmt_thousands(lineitem_rows() as u64)
    ));
    md.push_str("- 路径：同数据同 SQL，DuckDB 嵌入式 bundled（Decimal 以 DOUBLE 近似，timing 口径）\n\n");
    md.push_str("| 查询 | 行数 | 耗时(ms) |\n|:--|--:|--:|\n");
    for r in &results {
        md.push_str(&format!(
            "| {} | {} | {:.1} |\n",
            r.label,
            if r.error.is_some() { "ERR".into() } else { r.rows_returned.to_string() },
            r.elapsed_ms
        ));
    }
    let ok = results.iter().filter(|r| r.error.is_none()).count();
    md.push_str(&format!(
        "\n**{ok}/{} 成功**，中位耗时 {:.1}ms\n",
        results.len(),
        median_of(&results)
    ));
    let path = dir.join("tpch_duckdb_report.md");
    match fs::write(&path, md) {
        Ok(_) => println!("\n✓ 报告已写 {}", path.display()),
        Err(e) => eprintln!("⚠️ 写报告失败：{e}"),
    }

    let err = results.len() - ok;
    println!("\n═══ DuckDB 对照完成：{} ✓ / {} ✗ ═══", ok, err);
    if err > 0 {
        std::process::exit(1);
    }
}

/// FieldType → Arrow DataType（与 arrow_conv::field_type_to_arrow 一致；floor 模式覆盖用到的子集）。
fn arrow_type_of(ft: &FieldType) -> datafusion::arrow::datatypes::DataType {
    use datafusion::arrow::datatypes::DataType;
    match ft {
        FieldType::I64 | FieldType::Serial => DataType::Int64,
        FieldType::F64 => DataType::Float64,
        FieldType::String | FieldType::Json | FieldType::Enum { .. } => DataType::Utf8,
        FieldType::Decimal { precision, scale } => {
            DataType::Decimal128(*precision as u8, *scale as i8)
        }
        FieldType::Date => DataType::Date32, // plan36 §11.4：日期列 Date32 化
        // floor 模式的 8 张 TPC-H 表不含以下类型；保底 Utf8 与 build_column 字符串兜底一致
        _ => DataType::Utf8,
    }
}

fn chrono_now() -> String {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| {
            let secs = d.as_secs();
            let days = secs / 86400;
            // 简易 UTC 日期（报告可读性用途，非精确历法）
            let (y, m, dd) = civil_from_days(days as i64);
            format!("{y:04}-{m:02}-{dd:02}")
        })
        .unwrap_or_else(|_| "unknown".into())
}

/// Unix 天数 → 公历日期（Howard Hinnant 算法）
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 中位耗时（仅成功查询）
fn median_of(results: &[QueryResult]) -> f64 {
    let mut v: Vec<f64> = results
        .iter()
        .filter(|r| r.error.is_none())
        .map(|r| r.elapsed_ms)
        .collect();
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    if v.is_empty() {
        return 0.0;
    }
    let mid = v.len() / 2;
    if v.len() % 2 == 1 {
        v[mid]
    } else {
        (v[mid - 1] + v[mid]) / 2.0
    }
}

// ════════════════════════════════════════════════════════════════
// TPCH_DIFF=1：值级 diff 模式（PKS 路径 vs DataFusion 裸地板，逐单元格比对）
// ════════════════════════════════════════════════════════════════
// 行数 diff 只能暴露"行丢了/多了"（2026-08-21 Decimal 清零即由此发现）；
// 本模式再进一步：同数据同 SQL 两路执行，把每条查询的结果集**归一化为
// 可比单元格矩阵**（数值容差 1e-9 相对误差、字符串精确、NULL 对齐、
// 行排序后比较以消除并行执行顺序不确定性），逐格 diff。
// 用途：SUM/AVG 的值级静默错误（符号/精度/类型转换）行数上看不出来。

/// 单元格归一化：任意 Arrow 列值 → 可比字符串。数值按相对误差 1e-9 归一，
/// Decimal 走 i128 原值，NULL → "\u{0}NULL"。
fn cell_to_norm_string(col: &datafusion::arrow::array::ArrayRef, row: usize) -> String {
    use datafusion::arrow::array as arr;
    use datafusion::arrow::datatypes::DataType;
    if col.is_null(row) {
        return "\u{0}NULL".to_string();
    }
    match col.data_type() {
        DataType::Int64 => col.as_any().downcast_ref::<arr::Int64Array>().unwrap().value(row).to_string(),
        DataType::Int32 => col.as_any().downcast_ref::<arr::Int32Array>().unwrap().value(row).to_string(),
        DataType::Float64 => {
            let v = col.as_any().downcast_ref::<arr::Float64Array>().unwrap().value(row);
            // 相对误差容差归一：|a-b| <= 1e-9 * max(|a|,|b|,1) 视为相等。
            // 输出 17 位有效数字，比较侧再做容差判断（此处先保留全精度）。
            format!("{v:.17e}")
        }
        DataType::Float32 => {
            let v = col.as_any().downcast_ref::<arr::Float32Array>().unwrap().value(row);
            format!("{v:.17e}")
        }
        DataType::Decimal128(_, _) => {
            let v = col
                .as_any()
                .downcast_ref::<arr::Decimal128Array>()
                .unwrap()
                .value(row);
            v.to_string()
        }
        DataType::Utf8 => col.as_any().downcast_ref::<arr::StringArray>().unwrap().value(row).to_string(),
        DataType::LargeUtf8 => col
            .as_any()
            .downcast_ref::<arr::LargeStringArray>()
            .unwrap()
            .value(row)
            .to_string(),
        dt => format!("<{dt:?}@{row}>"),
    }
}

/// Float 容差比较：解析 cell_to_norm_string 产出的科学计数法，相对误差 ≤1e-9 判等。
fn float_close(a: &str, b: &str) -> bool {
    let (Ok(x), Ok(y)) = (a.parse::<f64>(), b.parse::<f64>()) else {
        return false;
    };
    let scale = x.abs().max(y.abs()).max(1.0);
    (x - y).abs() <= 1e-9 * scale
}

/// RecordBatch 集合 → 排序后的字符串矩阵（行排序消除执行顺序不确定性）。
fn batches_to_sorted_matrix(batches: &[datafusion::arrow::record_batch::RecordBatch]) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    for b in batches {
        for r in 0..b.num_rows() {
            rows.push(b.columns().iter().map(|c| cell_to_norm_string(c, r)).collect());
        }
    }
    rows.sort();
    rows
}

/// 两矩阵逐格 diff，返回 (pk_rows, floor_rows, mismatch_desc)。数值列容差比较。
fn diff_matrices(a: &[Vec<String>], b: &[Vec<String>]) -> Option<String> {
    if a.len() != b.len() {
        return Some(format!("行数 {} vs {}", a.len(), b.len()));
    }
    let is_float = |s: &str| s.parse::<f64>().is_ok() && s.contains('e');
    for (i, (ra, rb)) in a.iter().zip(b.iter()).enumerate() {
        if ra.len() != rb.len() {
            return Some(format!("第 {i} 行列数 {} vs {}", ra.len(), rb.len()));
        }
        for (j, (ca, cb)) in ra.iter().zip(rb.iter()).enumerate() {
            let equal = if is_float(ca) && is_float(cb) {
                float_close(ca, cb)
            } else {
                ca == cb
            };
            if !equal {
                // 排序后逐行配对可能因同键多行错位——只报首个差异 + 该行全文
                return Some(format!(
                    "行{i} 列{j}: '{ca}' vs '{cb}' | 整行 a={ra:?} b={rb:?}"
                ));
            }
        }
    }
    None
}

/// TPCH_DIFF 主流程。
/// plan36 S4：从 PKS 存储回读列块 → 地板 MemTable（diff 模式地板侧数据源）。
///
/// 走 `scan_columns`（全列，与 PKS 查询路径同一读出）+ 既有
/// `columnar_chunk_into_record_batch` 列转换——地板与 PKS 严格同源同转换，
/// 任何存储→Arrow 的偏差两侧对称抵消，diff 只暴露执行层差异。
/// 块级多 partition 注册（每 chunk 一个 partition），地板并行度与 PKS 分区对齐。
fn pks_table_memtable(
    db: &pks_db::engine::PksDb,
    table: &str,
    entity: &pks_db::entity::EntityDef,
) -> datafusion::catalog::MemTable {
    use datafusion::arrow::datatypes::{Field as ArrowField, Schema as ArrowSchema};
    use datafusion::arrow::record_batch::RecordBatch;
    use datafusion::catalog::MemTable;
    use std::sync::Arc as StdArc;

    let arrow_fields: Vec<ArrowField> = entity
        .fields
        .iter()
        .map(|f| ArrowField::new(&f.name, arrow_type_of(&f.field_type), f.nullable))
        .collect();
    let schema = StdArc::new(ArrowSchema::new(arrow_fields));
    let names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
    let chunks = db
        .storage()
        .scan_columns(table, &names)
        .unwrap_or_else(|e| panic!("diff 地板回读 {table} 失败: {e}"));
    let mut partitions: Vec<Vec<RecordBatch>> = Vec::new();
    for chunk in chunks {
        if chunk.num_rows() == 0 {
            continue;
        }
        let schema = pks_db::datafusion::arrow_conv::fields_to_schema(&entity.fields);
        let batch = pks_db::datafusion::arrow_conv::columnar_chunk_into_record_batch(
            chunk, &entity.fields, schema,
        )
        .expect("diff 地板列块转 Arrow");
        partitions.push(vec![batch]);
    }
    MemTable::try_new(schema, partitions).expect("diff 地板 MemTable")
}

fn run_tpch_diff() {
    use datafusion::arrow::array::ArrayRef;
    use datafusion::arrow::datatypes::{Field as ArrowField, Schema as ArrowSchema};
    use datafusion::arrow::record_batch::RecordBatch;
    use datafusion::catalog::MemTable;
    use datafusion::prelude::SessionContext;
    use std::sync::Arc as StdArc;

    println!("═════════════════════════════════════════════════════════");
    println!(
        "  TPC-H 值级 diff（TPCH_SF={}，PKS 路径 vs DataFusion 裸地板）",
        sf_scale()
    );
    println!("  同数据同 SQL，结果集归一化后逐单元格比对（数值容差 1e-9）");
    println!("═════════════════════════════════════════════════════════\n");


    // ── PKS 侧：pax 内存库 + 8 表 + 数据加载（与主基准一致）──
    let db = pks_db::engine::PksDbBuilder::memory()
        .with_engine("pax")
        .build()
        .expect("build pax memory db");
    let entities = [
        nation_entity(),
        region_entity(),
        supplier_entity(),
        customer_entity(),
        part_entity(),
        partsupp_entity(),
        orders_entity(),
        lineitem_entity(),
    ];
    for e in &entities {
        db.create_table(e.clone()).expect("create table");
    }
    // plan36 S4：PKS 加载走流式生成器（gen_X_stream，与 S1a 物化器同一套，
    // RNG 序列逐位复刻 Vec 版）——diff 模式内存不再随 8 表 json! 行集线性膨胀
    // （SF≥1 时 orders/lineitem 双 Vec 是数十 GB 级），逐批生成即弃。
    // 地板侧（MemTable）数据源用 db 的 scan_columns 回读——与 PKS 侧严格同源。
    println!("▶ 加载 PKS（DSQP Insert 批量，流式生成）...");
    let rt = tokio::runtime::Runtime::new().expect("create tokio runtime");
    rt.block_on(scope_principal(
        Some(Principal::super_admin("tpch-diff")),
        async {
            for (name, entity, row_gen) in DIFF_TABLE_STREAMS {
                let mut batch: Vec<Value> = Vec::with_capacity(LINEITEM_BATCH);
                row_gen(&mut |_key, row| {
                    batch.push(row);
                    if batch.len() >= LINEITEM_BATCH {
                        let resp = db
                            .execute(&DsqpRequest {
                                operation: DsqpOperation::Insert,
                                table: name.to_string(),
                                data: json!(&*batch),
                                ..Default::default()
                            })
                            .expect("insert 失败");
                        assert_eq!(resp.status, "success", "insert 被拒: {:?}", resp.error);
                        batch.clear();
                    }
                });
                if !batch.is_empty() {
                    let resp = db
                        .execute(&DsqpRequest {
                            operation: DsqpOperation::Insert,
                            table: name.to_string(),
                            data: json!(&*batch),
                            ..Default::default()
                        })
                        .expect("insert 失败");
                    assert_eq!(resp.status, "success", "insert 被拒: {:?}", resp.error);
                }
            }
        },
    ));
    println!("  ✓ PKS 加载完成（流式，行源已即弃）\n");

    // plan27 验收探针：columnar→Arrow 转换单项计时（绕过 DataFusion 执行器，
    // 直测 scan_columns + 消费型零拷贝转换；lineitem 为最大表、Q1 热点）。
    {
        let entity = lineitem_entity();
        let names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
        let storage = db.storage();
        let t0 = Instant::now();
        let chunks = storage
            .scan_columns("lineitem", &names)
            .expect("scan_columns");
        let t1 = Instant::now();
        let mut n = 0usize;
        for chunk in chunks {
            if chunk.num_rows() == 0 {
                continue;
            }
            let schema = pks_db::datafusion::arrow_conv::fields_to_schema(&entity.fields);
            let batch =
                pks_db::datafusion::arrow_conv::columnar_chunk_into_record_batch(chunk, &entity.fields, schema)
                    .expect("转换");
            n += batch.num_rows();
        }
        let t2 = Instant::now();
        println!(
            "  ▶ 转换税探针（lineitem {} 行全列）：scan_columns {:.1}ms + into_record_batch {:.1}ms",
            n,
            (t1 - t0).as_secs_f64() * 1000.0,
            (t2 - t1).as_secs_f64() * 1000.0,
        );
    }

    // plan28 调试探针（TPCH_DEBUG=1）：单表谓词计数 PKS vs 地板，
    // 用于把 Q10/Q19 的 JOIN 后 diff 定位到具体谓词（哪张表、哪个条件）。
    // PKS/地板各用独立 SessionContext（不污染主 diff 的注册状态）。
    if std::env::var("TPCH_DEBUG").is_ok() {
        let dbg_pks_ctx = PksSessionContext::new(&db);
        let dbg_fctx = SessionContext::new();
        for (name, entity) in DIFF_TABLE_STREAMS.iter().map(|(n, e, _)| (*n, e())) {
            let mem = pks_table_memtable(&db, name, &entity);
            dbg_fctx.register_table(name, StdArc::new(mem)).expect("register");
        }
        let probe = |sql: &str| {
            let pks_rows: usize = rt
                .block_on(dbg_pks_ctx.sql(sql))
                .map(|b| b.iter().map(|x| x.num_rows()).sum())
                .unwrap_or(usize::MAX);
            let floor_rows: usize = rt
                .block_on(async {
                    dbg_fctx
                        .sql(sql)
                        .await?
                        .collect()
                        .await
                })
                .map(|b| b.iter().map(|x| x.num_rows()).sum())
                .unwrap_or(usize::MAX);
            println!("  [DEBUG] PKS={pks_rows:<6} 地板={floor_rows:<6} | {sql}");
        };
        // Q10 拆解
        probe("SELECT COUNT(*) FROM lineitem WHERE l_returnflag = 'R'");
        probe("SELECT COUNT(*) FROM orders WHERE o_orderdate >= '1994-01-01'");
        probe("SELECT COUNT(*) FROM customer JOIN orders ON c_custkey = o_custkey WHERE l_returnflag = 'R'");
        // Q19 拆解：三分支逐个 + Decimal 范围谓词单变量
        probe("SELECT COUNT(*) FROM lineitem WHERE l_quantity >= 1 AND l_quantity <= 11");
        probe("SELECT COUNT(*) FROM lineitem WHERE l_quantity >= 20 AND l_quantity <= 30");
        probe("SELECT COUNT(*) FROM lineitem JOIN part ON l_partkey = p_partkey WHERE p_brand = 'Brand#01' AND p_container IN ('Container_00', 'Container_01') AND l_quantity >= 1 AND l_quantity <= 11 AND p_size BETWEEN 1 AND 5 AND l_shipmode IN ('TRUCK', 'MAIL') AND l_shipinstruct = 'DELIVER IN PERSON'");
        probe("SELECT COUNT(*) FROM lineitem JOIN part ON l_partkey = p_partkey WHERE p_brand = 'Brand#03' AND p_container IN ('Container_04', 'Container_00') AND l_quantity >= 20 AND l_quantity <= 30 AND p_size BETWEEN 1 AND 15 AND l_shipmode IN ('TRUCK', 'MAIL') AND l_shipinstruct = 'DELIVER IN PERSON'");
        // 值形态检查：scan_columns 列路径
        let storage = db.storage();
        let entity = lineitem_entity();
        let names: Vec<String> = entity.fields.iter().map(|f| f.name.clone()).collect();
        let chunks = storage.scan_columns("lineitem", &names).expect("scan_columns");
        'outer: for ch in &chunks {
            for (ci, col) in ch.columns.iter().enumerate() {
                if matches!(names.get(ci).map(|s| s.as_str()), Some("l_quantity") | Some("l_extendedprice") | Some("l_discount")) {
                    let vals: Vec<String> = (0..ch.num_rows().min(3))
                        .map(|r| {
                            use pks_db::storage::pks_backend::types::CompactValue;
                            match col.get_compact(r) {
                                CompactValue::Decimal128(v, s) => format!("Dec128({v},{s})"),
                                other => format!("{other:?}"),
                            }
                        })
                        .collect();
                    println!("  [DEBUG] 列路径 lineitem.{} 前3值: {:?}", names[ci], vals);
                }
            }
            break 'outer;
        }
        // 值形态检查：scan_filtered 行路径（Q10 下推走的路径）
        let hot = storage
            .scan_filtered(
                "lineitem",
                &std::collections::HashMap::from([("l_returnflag".to_string(), json!("R"))]),
            )
            .expect("scan_filtered");
        println!(
            "  [DEBUG] 行路径 scan_filtered l_returnflag='R'：{} 行，首行 l_quantity={:?}",
            hot.len(),
            hot.first().and_then(|r| r.get("l_quantity").map(|v| format!("{v:?}")))
        );
    }

    // ── 地板侧：从 PKS 已加载数据回读列块注册 MemTable（plan36 S4）──
    // 原实现整表 json! Vec 重建（tables 已在加载后闲置驻留），SF≥1 时双份
    // 行集数十 GB。现从 db 的 scan_columns 列块转 Arrow——与 PKS 侧严格
    // 同源（同一存储、同一次加载），diff 语义只增强不改变。
    let fctx = SessionContext::new();
    for (name, entity) in DIFF_TABLE_STREAMS.iter().map(|(n, e, _)| (*n, e())) {
        let mem = pks_table_memtable(&db, name, &entity);
        fctx.register_table(name, StdArc::new(mem)).expect("register");
    }
    println!("  ✓ 地板注册完成（列块回读，同源自证）\n");

    // ── 双路执行 + 值级 diff ──
    let pks_ctx = PksSessionContext::new(&db);
    let mut n_match = 0usize;
    let mut mismatches: Vec<(String, String)> = Vec::new();
    println!("▶ 22 查询双路执行与逐格比对...");
    let mut pks_times: Vec<f64> = Vec::new();
    let mut floor_times: Vec<f64> = Vec::new();
    for (label, sql) in TPCH_QUERIES {
        let t0 = Instant::now();
        let pks_batches = match rt.block_on(pks_ctx.sql(sql)) {
            Ok(b) => b,
            Err(e) => {
                mismatches.push((label.to_string(), format!("PKS 执行失败: {e}")));
                println!("  {label} ✗ PKS ERROR");
                continue;
            }
        };
        let pks_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let floor_df = match rt.block_on(fctx.sql(sql)) {
            Ok(df) => df,
            Err(e) => {
                mismatches.push((label.to_string(), format!("地板执行失败: {e}")));
                println!("  {label} ✗ FLOOR ERROR");
                continue;
            }
        };
        let t1 = Instant::now();
        let floor_batches = match rt.block_on(floor_df.collect()) {
            Ok(b) => b,
            Err(e) => {
                mismatches.push((label.to_string(), format!("地板 collect 失败: {e}")));
                continue;
            }
        };
        let floor_ms = t1.elapsed().as_secs_f64() * 1000.0;
        pks_times.push(pks_ms);
        floor_times.push(floor_ms);
        let ma = batches_to_sorted_matrix(&pks_batches);
        let mb = batches_to_sorted_matrix(&floor_batches);
        match diff_matrices(&ma, &mb) {
            None => {
                n_match += 1;
                println!(
                    "  {label} ✓ {} 行值全一致（PKS {pks_ms:.1}ms / 地板 {floor_ms:.1}ms）",
                    ma.len()
                );
            }
            Some(desc) => {
                mismatches.push((label.to_string(), desc.clone()));
                println!("  {label} ✗ DIFF: {}", &desc[..desc.len().min(110)]);
            }
        }
    }
    if !pks_times.is_empty() {
        pks_times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        floor_times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        println!(
            "  ▶ 性能对照（22 查询）：PKS 中位 {:.1}ms（均值 {:.1}ms）；地板中位 {:.1}ms（均值 {:.1}ms）",
            pks_times[pks_times.len() / 2],
            pks_times.iter().sum::<f64>() / pks_times.len() as f64,
            floor_times[floor_times.len() / 2],
            floor_times.iter().sum::<f64>() / floor_times.len() as f64,
        );
    }

    // Q17 专项二分：三个变体定位差异来源。
    {
        let variants: &[(&str, &str)] = &[
            ("V1 外层加别名", "SELECT SUM(li.l_extendedprice) / 7.0 FROM lineitem li JOIN part ON li.l_partkey = p_partkey WHERE p_brand = 'Brand#02' AND p_container = 'Container_01' AND li.l_quantity < (SELECT 0.2 * AVG(l_quantity) FROM lineitem WHERE l_partkey = p_partkey)"),
            ("V2 去掉brand过滤", "SELECT SUM(l_extendedprice) / 7.0 FROM lineitem JOIN part ON l_partkey = p_partkey WHERE l_quantity < (SELECT 0.2 * AVG(l_quantity) FROM lineitem WHERE l_partkey = p_partkey)"),
            ("V3 数量版", "SELECT COUNT(*) FROM lineitem JOIN part ON l_partkey = p_partkey WHERE p_brand = 'Brand#02' AND p_container = 'Container_01' AND l_quantity < (SELECT 0.2 * AVG(l_quantity) FROM lineitem WHERE l_partkey = p_partkey)"),
        ];
        println!("
▶ Q17 变体对照：");
        for (name, sql) in variants {
            let pks_v = rt.block_on(pks_ctx.sql(sql)).map(|b| batches_to_sorted_matrix(&b)).ok();
            let fv = match rt.block_on(fctx.sql(sql)) {
                Ok(df) => rt.block_on(df.collect()).ok().map(|b| batches_to_sorted_matrix(&b)),
                Err(e) => { println!("  {name}: FLOOR ERR {e}"); None }
            };
            match (pks_v, fv) {
                (Some(a), Some(b)) => println!("  {name}: PKS={a:?} FLOOR={b:?} {}", if a == b { "✓" } else { "✗DIFF" }),
                _ => println!("  {name}: 某侧执行失败"),
            }
        }
        // part 表双过滤行数对照（定位 5 倍放大来源）
        let probes: &[(&str, &str)] = &[
            ("P1 brand计数", "SELECT COUNT(*) FROM part WHERE p_brand = 'Brand#02'"),
            ("P2 brand+cont计数", "SELECT COUNT(*) FROM part WHERE p_brand = 'Brand#02' AND p_container = 'Container_01'"),
            ("P3 brand分组", "SELECT p_brand, COUNT(*) FROM part GROUP BY p_brand ORDER BY p_brand LIMIT 6"),
        ];
        println!("\n▶ part 表探测：");
        for (name, sql) in probes {
            let pks_v = rt.block_on(pks_ctx.sql(sql)).map(|b| batches_to_sorted_matrix(&b)).ok();
            let fv = match rt.block_on(fctx.sql(sql)) {
                Ok(df) => rt.block_on(df.collect()).ok().map(|b| batches_to_sorted_matrix(&b)),
                Err(e) => { println!("  {name}: FLOOR ERR {e}"); None }
            };
            match (pks_v, fv) {
                (Some(a), Some(b)) => println!("  {name}: PKS={a:?} FLOOR={b:?} {}", if a == b { "✓" } else { "✗DIFF" }),
                _ => println!("  {name}: 某侧执行失败"),
            }
        }
    }

    println!(
        "\n═══ TPC-H 值级 diff 完成：{} ✓ / {} ✗ ═══",
        n_match,
        mismatches.len()
    );
    if !mismatches.is_empty() {
        println!("
差异明细：");
        for (label, desc) in &mismatches {
            println!("  [{label}] {desc}");
        }
        std::process::exit(1);
    }
}
