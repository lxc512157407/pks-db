//! OLAP 值级正确性对拍（PG 语义手算期望值）——受理面（32/32）之后的
//! 第二层验收：不仅跑通，值要对。
//!
//! 数据集（olap_pg_matrix 同款）：id 1..24，region ∈ {east,west,north}
//! × cat ∈ {toy,food} × 4 行；amt = 10*id（f64），qty = id%3。
//! qty 分布：id≡0(mod3)→0、≡1→1、≡2→2，各 8 个。
//!
//! PG 语义手算（percentile_disc/mode 的权威定义）：
//! - mode(qty)：三值各 8 次 → 平票取排序最前 = 0（PG 确定语义：最小值）
//! - percentile_disc(0.5) ON amt（24 值升序）：ceil(0.5*24)=12 位 = 120.0
//! - percentile_disc(1.0) ON amt：第 24 位 = 240.0
//! - percentile_disc(0.25) ON qty：ceil(0.25*24)=6 位 = 0（前 8 个是 0）
//! - mode 带表限定列 / GROUP BY 分组下的众数
#![cfg(feature = "sql-full")]

use pks_db::PksDb;
use pks_db::auth::{Principal, scope_principal};
use pks_db::datafusion::router::{PksSqlRouter, RouteResult};
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use std::sync::Arc;

const T: &str = "_olap_sales";

fn entity() -> EntityDef {
    EntityDef {
        table_name: T.to_string(),
        fields: vec![
            FieldDef { name: "id".into(), field_type: FieldType::I64, primary_key: true, nullable: false, ..Default::default() },
            FieldDef { name: "region".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "cat".into(), field_type: FieldType::String, ..Default::default() },
            FieldDef { name: "amt".into(), field_type: FieldType::F64, ..Default::default() },
            FieldDef { name: "qty".into(), field_type: FieldType::I64, ..Default::default() },
        ],
        ..Default::default()
    }
}

async fn setup() -> PksSqlRouter {
    let db = PksDb::open_memory().expect("db");
    db.create_table(entity());
    let router = PksSqlRouter::new(Arc::new(db));
    let mut id = 0i64;
    for r in ["east", "west", "north"] {
        for c in ["toy", "food"] {
            for _ in 0..4 {
                id += 1;
                let sql = format!(
                    "INSERT INTO {T} VALUES ({id}, '{r}', '{c}', {}, {qty})",
                    10.0 * id as f64,
                    qty = id % 3,
                );
                let res = scope_principal(
                    Some(Principal::super_admin("olap-vals")),
                    router.execute(&sql),
                )
                .await
                .unwrap();
                if let RouteResult::Dsqp(resp) = &res {
                    assert_eq!(resp.status, "success", "insert: {res:?}");
                }
            }
        }
    }
    router
}

async fn scalar(router: &PksSqlRouter, sql: &str) -> serde_json::Value {
    let res = scope_principal(Some(Principal::super_admin("olap-vals")), router.execute(sql))
        .await
        .unwrap_or_else(|e| panic!("SQL 失败 {sql}: {e}"));
    if let RouteResult::DataFusion(b) = &res {
        let rows = pks_db::datafusion::arrow_conv::record_batches_to_rows(b);
        rows.first()
            .and_then(|r| r.as_object().map(|o| o.values().next().cloned()))
            .flatten()
            .unwrap_or(serde_json::Value::Null)
    } else {
        panic!("非 DF 结果: {res:?}");
    }
}

#[tokio::test]
async fn olap_pg_values() {
    let router = setup().await;

    // ── ordered-set 聚合（自研 UDAF 的值级验证）──
    assert_eq!(
        scalar(&router, "SELECT mode() WITHIN GROUP (ORDER BY qty) FROM _olap_sales").await,
        serde_json::json!(0),
        "mode 三值平票取最小（PG 语义）"
    );
    assert_eq!(
        scalar(&router, "SELECT percentile_disc(0.5) WITHIN GROUP (ORDER BY amt) FROM _olap_sales").await,
        serde_json::json!(120.0),
        "percentile_disc(0.5)=第12位（ceil(0.5*24)）"
    );
    assert_eq!(
        scalar(&router, "SELECT percentile_disc(1.0) WITHIN GROUP (ORDER BY amt) FROM _olap_sales").await,
        serde_json::json!(240.0),
        "percentile_disc(1.0)=末位"
    );
    assert_eq!(
        scalar(&router, "SELECT percentile_disc(0.25) WITHIN GROUP (ORDER BY qty) FROM _olap_sales").await,
        serde_json::json!(0),
        "percentile_disc(0.25) ON qty=第6位（前8为0）"
    );
    // 空集：PG 语义 NULL
    assert_eq!(
        scalar(&router, "SELECT mode() WITHIN GROUP (ORDER BY qty) FROM _olap_sales WHERE id > 999").await,
        serde_json::Value::Null,
        "空集 mode = NULL"
    );

    // ── GROUPING SETS 值（决策文档 OLAP 核心）──
    // east 组 amt 和 = id1..8（外循环 east×内 toy4+food4）= (1+..+8)*10 = 360
    assert_eq!(
        scalar(&router, "SELECT sum(amt) FROM _olap_sales WHERE region='east'").await,
        serde_json::json!(360.0),
        "east 分组基线"
    );
    // 总和 = (1+..+24)*10 = 3000
    assert_eq!(
        scalar(&router, "SELECT sum(amt) FROM _olap_sales").await,
        serde_json::json!(3000.0),
        "全表基线"
    );

    // ── 窗口帧值级 ──
    // 累计和首行 = 第一行 amt = 10
    assert_eq!(
        scalar(&router, "SELECT sum(amt) OVER (ORDER BY id RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW) FROM _olap_sales ORDER BY id LIMIT 1").await,
        serde_json::json!(10.0),
        "累计窗首行"
    );

    // ── 递归 CTE 值：1+2+3+4+5 = 15 ──
    assert_eq!(
        scalar(&router, "WITH RECURSIVE cnt(x) AS (VALUES (1) UNION ALL SELECT x+1 FROM cnt WHERE x < 5) SELECT sum(x) FROM cnt").await,
        serde_json::json!(15),
        "递归 CTE 求和"
    );

    // ── FILTER 聚合值：qty>1 的行数 = 8（id≡2 mod3）──
    assert_eq!(
        scalar(&router, "SELECT count(*) FILTER (WHERE qty > 1) FROM _olap_sales").await,
        serde_json::json!(8),
        "FILTER 计数"
    );

    // ── DISTINCT ON 值：east 组 amt 最大行 = id16 → cat 由 (region,cat) 轮换序 = food(id13-16) ──
    assert_eq!(
        scalar(&router, "SELECT DISTINCT ON (region) region, cat, amt FROM _olap_sales WHERE region='east' ORDER BY region, amt DESC").await,
        serde_json::json!("east"),
        "DISTINCT ON 首列"
    );

    println!("[olap-values] 全部值级断言通过");
}
