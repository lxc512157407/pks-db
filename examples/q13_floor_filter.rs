//! 二十四期对照：NOT LIKE '%special%requests%' 在纯 Arrow（地板口径）上的
//! FilterExec 成本——与 PKS scan→Arrow 后同 FilterExec 对拍，判定 Q13 的
//! 237ms Filter 税是"字符串求值本体"还是"我们出口形态（批大小/offsets）"。
//! 方法：生成 150 万 o_comment 同分布字符串 → MemTable → 同 SQL EXPLAIN
//! ANALYZE，看 FilterExec elapsed_compute。
use std::time::Instant;

fn main() {
    let rt = tokio::runtime::Runtime::new().expect("tokio rt");
    use datafusion::arrow::array::{ArrayRef, Int64Array, StringArray};
    use datafusion::arrow::datatypes::{Field as ArrowField, Schema as ArrowSchema};
    use datafusion::arrow::record_batch::RecordBatch;
    use datafusion::catalog::MemTable;
    use datafusion::prelude::SessionContext;
    use std::sync::Arc as StdArc;

    // o_comment 同分布：随机词组合（dbgen POOL 词表子集，~97% 不含 special requests）
    let words = [
        "regular", "packages", "quickly", "final", "requests", "special", "carefully",
        " ironic", "theodolites", "pinto", "beans", "above", "even", "deposits", "furiously",
        "blithely", "fluffily", "silent", "instructions", "haggle", "bold", "decrements",
        "dolites", "slyly", "entail", "foxes", "according", "dogged", "forges",
    ];
    let mut state: u64 = 0x9E3779B97F4A7C15;
    let mut rnd = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    const N: usize = 1_500_000;
    let t0 = Instant::now();
    let mut comments: Vec<String> = Vec::with_capacity(N);
    for _ in 0..N {
        let a = words[(rnd() % words.len() as u64) as usize];
        let b = words[(rnd() % words.len() as u64) as usize];
        comments.push(format!("{a} {b}"));
    }
    println!("生成 {N} o_comment：{:.0}ms", t0.elapsed().as_millis());

    rt.block_on(async {
        let ctx = SessionContext::new();
        const BATCH: usize = 65_536; // 地板口径大批
        let mut batches = Vec::new();
        for (bi, chunk) in comments.chunks(BATCH).enumerate() {
            let arr: ArrayRef = StdArc::new(StringArray::from(chunk.to_vec()));
            let keys: ArrayRef = StdArc::new(Int64Array::from(
                chunk.iter().enumerate().map(|(i, _)| (bi * BATCH + i) as i64).collect::<Vec<_>>(),
            ));
            let schema = StdArc::new(ArrowSchema::new(vec![
                ArrowField::new("o_orderkey", datafusion::arrow::datatypes::DataType::Int64, false),
                ArrowField::new("o_custkey", datafusion::arrow::datatypes::DataType::Int64, false),
                ArrowField::new("o_comment", datafusion::arrow::datatypes::DataType::Utf8, false),
            ]));
            let cust: ArrayRef = StdArc::new(Int64Array::from(
                chunk.iter().scan(1i64, |s, _| { *s += (*s % 7 == 0) as i64; Some(*s) }).collect::<Vec<_>>(),
            ));
            let batch = RecordBatch::try_new(schema.clone(), vec![keys, cust, arr]).expect("batch");
            batches.push(batch);
        }
        let table = MemTable::try_new(
            StdArc::new(ArrowSchema::new(vec![
                ArrowField::new("o_orderkey", datafusion::arrow::datatypes::DataType::Int64, false),
                ArrowField::new("o_custkey", datafusion::arrow::datatypes::DataType::Int64, false),
                ArrowField::new("o_comment", datafusion::arrow::datatypes::DataType::Utf8, false),
            ])),
            vec![batches],
        )
        .expect("memtable");
        ctx.register_table("orders", StdArc::new(table)).expect("register");

        // 与 Q13 同款谓词 + 后续 join/聚合消费形态近似（简化为聚合计数出口）
        let sql = "SELECT COUNT(o_orderkey) FROM orders WHERE o_comment NOT LIKE '%special%requests%'";
        let df = ctx.sql(sql).await.expect("sql");
        let explained = df.clone().explain(false, true).expect("explain").collect().await.expect("collect");
        for b in &explained {
            use datafusion::arrow::array::Array;
            use datafusion::arrow::util::display::array_value_to_string;
            for i in 0..b.num_rows() {
                let v = b.columns().iter().map(|c| array_value_to_string(c, i).unwrap_or_default()).collect::<Vec<_>>().join(" | ");
                if v.contains("Filter") || v.contains("Scan") {
                    println!("{v}");
                }
            }
        }
        for round in 0..3 {
            let t = Instant::now();
            let df = ctx.sql(sql).await.expect("sql");
            let batches = df.collect().await.expect("run");
            let ms = t.elapsed().as_secs_f64() * 1000.0;
            println!("NOT LIKE 地板第{round}轮: {ms:.1}ms ({} 行)", batches.iter().map(|b| b.num_rows()).sum::<usize>());
        }
    });
}
