// 探针：plan65 S22 record 族投影 rowout 链——基行缺省合并的实锚观测。
// 用途：入库前探测（L1386 `(0,2)` vs 实得 `(1,2)` 的根因定位）；
//       不作为常驻回归（常驻 = pks-sql-compat / df_jsonop 单测 + 语料对拍）。
// 运行：cargo test -p pks-db --test probe_rowout_base --features sql-full -- --nocapture
#![cfg(feature = "sql-full")]

use pks_db::datafusion::{arrow_conv::record_batches_to_rows, PksSessionContext};
use pks_db::PksDb;
use serde_json::Value;

fn sql(db: &PksDb, s: &str) -> Result<Vec<Value>, String> {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("tokio runtime");
    let ctx = PksSessionContext::new(db);
    rt.block_on(async { ctx.sql(s).await })
        .map(|b| record_batches_to_rows(&b))
        .map_err(|e| e.to_string())
}

#[test]
fn probe_rowout_base_default_shapes() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("tokio runtime");
    let db = PksDb::open_memory().expect("db");

    // 复现 sweep 环境：CREATE TYPE / CREATE DOMAIN 先行（镜像落账）。
    for ddl in [
        "create type j_unordered_pair as (x int, y int)",
        "create domain j_ordered_pair as j_unordered_pair check((value).x <= (value).y)",
        "CREATE TYPE jsrec AS (i int, ia _int4, ia1 int[], ia2 int[][], ia3 int[][][], ia1d js_int_array_1d, ia2d js_int_array_2d, t text, ta text[], c char(10), ca char(10)[], ts timestamp, js json, jsb jsonb, jsa json[], rec jpop, reca jpop[])".replace("jpop", "j_unordered_pair").as_str(),
        "CREATE DOMAIN js_int_array_1d AS int[] CHECK(array_length(VALUE, 1) = 3)",
        "CREATE DOMAIN js_int_array_2d AS int[][] CHECK(array_length(VALUE, 2) = 3)",
    ] {
        if let Err(e) = sql(&db, ddl) {
            println!("DDL FAIL [{ddl}]: {e}");
        }
    }

    // 形状 1：L1386——typed 域复合基行 + 文档缺 y。期望 (0,2)。
    println!(
        "L1386 row(1,2)::j_ordered_pair + {{\"x\":0}} => {:?}",
        sql(&db, "SELECT json_populate_record(row(1,2)::j_ordered_pair, '{\"x\": 0}')")
    );
    // 形状 2：L1358——裸 row 基行（无类型名，键序推 specs）。期望 (0,1)。
    println!(
        "L1358 row(1,2) + {{f1:0,f2:1}} => {:?}",
        sql(&db, "SELECT json_populate_record(row(1,2), '{\"f1\": 0, \"f2\": 1}')")
    );
    // 形状 3：j_ordered_pair 全键文档。期望 (0,1)。
    println!(
        "L1369 null::j_ordered_pair + {{x:0,y:1}} => {:?}",
        sql(&db, "SELECT json_populate_record(null::j_ordered_pair, '{\"x\": 0, \"y\": 1}')")
    );
    // 形状 4：域数组列（CREATE DOMAIN 后 ia1d 编型）。期望 {1,2,NULL}。
    println!(
        "ia1d domain col => {:?}",
        sql(&db, "SELECT ia1d FROM json_populate_record(NULL::jsrec, '{\"ia1d\": [1, \"2\", null]}') q")
    );
}

/// plan65 S25 探针：jsonb_exists_all 空数组 `'{}'::text[]` 到达形态与终判值。
#[test]
fn probe_exists_all_empty_array() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("tokio runtime");
    let db = PksDb::open_memory().expect("db");
    for query in [
        "SELECT jsonb_exists_all('{\"a\":null, \"b\":\"qq\"}', '{a,b}')",
        "SELECT jsonb_exists_all('{\"a\":null, \"b\":\"qq\"}', '{c,d}')",
        "SELECT jsonb_exists_all('{\"a\":null, \"b\":\"qq\"}', '{}'::text[])",
        "SELECT jsonb_exists_any('{\"a\":null, \"b\":\"qq\"}', '{}'::text[])",
    ] {
        println!("EXISTS_ALL [{query}] => {:?}", sql(&db, query));
    }
}

/// plan65 S25-B3 探针：jsonb 结构化比较序 vs 文本序——`j > '{"p":1}'` 计数
/// 对拍（PG 期望 884，文本序实得 634）。纯 Rust 模拟 PG 序规则：
/// 类型秩 object(3) > array(2) > string(1) > number(0)；同型对象比键集
/// （长度→逐键序→逐值）……先验「键长 vs p」假设能否凑出 884。
#[test]
fn probe_jsonb_order_count() {
    let data = std::fs::read_to_string("corpus/pg-regress-slt/data/jsonb.data")
        .expect("jsonb.data");
    let rows: Vec<serde_json::Value> = data
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("json line"))
        .collect();
    let pivot: serde_json::Value = serde_json::from_str(r#"{"p":1}"#).unwrap();
    // PG jsonb 对象比较：键集长度 → 排序键序列逐对（键名 string 比较）→
    // 全同则逐值。键名/字符串比较 = UTF8 字节序。
    fn cmp_jsonb(a: &serde_json::Value, b: &serde_json::Value) -> std::cmp::Ordering {
        use serde_json::Value as J;
        fn rank(v: &J) -> u8 {
            match v {
                J::Null => 0,
                J::Number(_) => 1,
                J::Bool(_) => 2,
                J::String(_) => 3,
                J::Array(_) => 4,
                J::Object(_) => 5,
            }
        }
        // 官方 jsonb 从 PG12 起类型序：null < number < string < object < array < boolean
        // （jsonb.ini 口径）；此处按 PG 12 文档序：
        fn rank12(v: &J) -> u8 {
            match v {
                J::Null => 0,
                J::Number(_) => 1,
                J::String(_) => 2,
                J::Object(_) => 3,
                J::Array(_) => 4,
                J::Bool(_) => 5,
            }
        }
        let (ra, rb) = (rank12(a), rank12(b));
        if ra != rb {
            return ra.cmp(&rb);
        }
        match (a, b) {
            (J::Null, J::Null) => std::cmp::Ordering::Equal,
            (J::Bool(x), J::Bool(y)) => x.cmp(y),
            (J::Number(x), J::Number(y)) => x
                .as_f64()
                .partial_cmp(&y.as_f64())
                .unwrap_or(std::cmp::Ordering::Equal),
            (J::String(x), J::String(y)) => x.as_bytes().cmp(y.as_bytes()),
            (J::Array(x), J::Array(y)) => {
                for (xa, ya) in x.iter().zip(y.iter()) {
                    let o = cmp_jsonb(xa, ya);
                    if o != std::cmp::Ordering::Equal {
                        return o;
                    }
                }
                x.len().cmp(&y.len())
            }
            (J::Object(x), J::Object(y)) => {
                // 键集长度先行
                if x.len() != y.len() {
                    return x.len().cmp(&y.len());
                }
                let mut kx: Vec<&String> = x.keys().collect();
                let mut ky: Vec<&String> = y.keys().collect();
                kx.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
                ky.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
                for (ka, kb) in kx.iter().zip(ky.iter()) {
                    let o = ka.as_bytes().cmp(kb.as_bytes());
                    if o != std::cmp::Ordering::Equal {
                        return o;
                    }
                }
                for ka in kx {
                    let o = cmp_jsonb(&x[ka.as_str()], &y[ka.as_str()]);
                    if o != std::cmp::Ordering::Equal {
                        return o;
                    }
                }
                std::cmp::Ordering::Equal
            }
            _ => std::cmp::Ordering::Equal,
        }
    }
    use std::cmp::Ordering;
    let gt = rows.iter().filter(|r| cmp_jsonb(r, &pivot) == Ordering::Greater).count();
    let eq = rows.iter().filter(|r| cmp_jsonb(r, &pivot) == Ordering::Equal).count();
    println!("PROBE structured >: {gt} (PG expect 884), =: {eq}");
    // 文本序对照（DF 现状：归一文本字节序）
    let norm = |v: &serde_json::Value| crate_jsonb_render(v);
    let ptext = norm(&pivot);
    let gt_text = rows
        .iter()
        .filter(|r| norm(r).as_bytes() > ptext.as_bytes())
        .count();
    println!("PROBE text-order >: {gt_text} (engine got 634)");
    // L2671 等值对拍：期望 1
    let target = r#"{"pos":98, "line":371, "node":"CBA", "indexed":true}"#;
    let tv: serde_json::Value = serde_json::from_str(target).unwrap();
    let eqc = rows
        .iter()
        .filter(|r| cmp_jsonb(r, &tv) == Ordering::Equal)
        .count();
    println!("PROBE structured =: {eqc} (PG expect 1)");
}

fn crate_jsonb_render(v: &serde_json::Value) -> String {
    // 近似引擎归一：键长+字典序、": " 分隔——够对照即可
    fn render(v: &serde_json::Value, out: &mut String) {
        use serde_json::Value as J;
        match v {
            J::Null => out.push_str("null"),
            J::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
            J::Number(n) => out.push_str(&n.to_string()),
            J::String(s) => {
                out.push('"');
                out.push_str(s);
                out.push('"');
            }
            J::Array(items) => {
                out.push('[');
                for (i, it) in items.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    render(it, out);
                }
                out.push(']');
            }
            J::Object(m) => {
                let mut ks: Vec<&String> = m.keys().collect();
                ks.sort_by(|a, b| a.len().cmp(&b.len()).then(a.as_bytes().cmp(b.as_bytes())));
                out.push('{');
                for (i, k) in ks.iter().enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    out.push('"');
                    out.push_str(k);
                    out.push_str("\": ");
                    render(&m[k.as_str()], out);
                }
                out.push('}');
            }
        }
    }
    let mut s = String::new();
    render(v, &mut s);
    s
}

/// plan65 S25-B3 探针：裸 unnest 可执行性 + json_object_keys 三形态
/// （DF 55 对 SELECT unnest(arr) 投影形态的支持面）。
#[test]
fn probe_bare_unnest_and_object_keys() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("tokio runtime");
    let db = PksDb::open_memory().expect("db");
    for query in [
        "SELECT unnest(ARRAY['a','b'])",
        "SELECT * FROM unnest(ARRAY['a','b'])",
        "select count(*) from (select unnest(array['f1','1']) as g) t",
    ] {
        println!("UNNEST [{query}] => {:?}", sql(&db, query));
    }
}
