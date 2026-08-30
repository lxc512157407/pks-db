//! plan39 S10 收益探针：字典编码的**引擎消费侧**收益对拍。
//!
//! 不验"字典解码比 lz4 快"（必然），验的是：**DataFusion 对 DictionaryArray
//! 的 group key / filter 是否真有 unwrap 优化**——
//!   有 → 扫描层直出 DictionaryArray = 全链红利，S10 立项过门（≥2x）；
//!   无（引擎边界立刻 cast 回 Utf8）→ 红利蒸发，S10 死刑，负结果落账。
//!
//! 方法：同一份合成 lineitem（低基数列 l_returnflag 3 值 / l_linestatus 2 值，
//! 与 TPC-H 真实基数一致）注册两版 MemTable——Utf8 版 vs Dictionary(Int8,Utf8)
//! 版，跑 Q1 形态（低基数 GROUP BY）+ 等值过滤各 3 轮取中位。
//!
//! 用法：cargo run --release --example dict_probe --features datafusion-integration
//! 环境变量 DICT_ROWS 控制行数（默认 6M = SF=10 lineitem 量级）。

use std::sync::Arc;
use std::time::Instant;

use arrow_array::{ArrayRef, Int64Array, Int8Array, RecordBatch, StringArray};
use arrow_schema::{DataType, Field, Schema, SchemaRef};
use datafusion::catalog::MemTable;
use datafusion::prelude::SessionContext;

const BATCH: usize = 8192;
// TPC-H 真实基数：l_returnflag ∈ {A,N,R}，l_linestatus ∈ {O,F}
const RETURNFLAGS: [&str; 3] = ["A", "N", "R"];
const LINESTATUS: [&str; 2] = ["O", "F"];

/// 按行数构建 lineitem 低基数列批次。dict_mode=true 时字符串列以
/// Dictionary(Int8, Utf8) 产出（= 字典编码帧的 Arrow 直出形态）。
fn build_lineitem(n: usize, dict_mode: bool) -> (SchemaRef, Vec<RecordBatch>) {
    let (rf_type, ls_type) = if dict_mode {
        (
            DataType::Dictionary(Box::new(DataType::Int8), Box::new(DataType::Utf8)),
            DataType::Dictionary(Box::new(DataType::Int8), Box::new(DataType::Utf8)),
        )
    } else {
        (DataType::Utf8, DataType::Utf8)
    };
    let schema: SchemaRef = Arc::new(Schema::new(vec![
        Field::new("l_returnflag", rf_type, false),
        Field::new("l_linestatus", ls_type, false),
        Field::new("l_quantity", DataType::Int64, false),
    ]));
    let mut batches = Vec::new();
    let mut done = 0usize;
    while done < n {
        let rows = BATCH.min(n - done);
        let qty: ArrayRef = Arc::new(Int64Array::from_iter_values(
            (0..rows).map(|i| ((i + done) % 50 + 1) as i64),
        ));
        let (rf, ls): (ArrayRef, ArrayRef) = if dict_mode {
            let rf_keys = Int8Array::from_iter_values((0..rows).map(|i| (i % 3) as i8));
            let ls_keys = Int8Array::from_iter_values((0..rows).map(|i| (i % 2) as i8));
            let rf_vals = Arc::new(StringArray::from(RETURNFLAGS.to_vec()));
            let ls_vals = Arc::new(StringArray::from(LINESTATUS.to_vec()));
            (
                Arc::new(arrow_array::DictionaryArray::<arrow_array::types::Int8Type>::new(
                    rf_keys, rf_vals,
                )),
                Arc::new(arrow_array::DictionaryArray::<arrow_array::types::Int8Type>::new(
                    ls_keys, ls_vals,
                )),
            )
        } else {
            (
                Arc::new(StringArray::from_iter_values(
                    (0..rows).map(|i| RETURNFLAGS[i % 3]),
                )),
                Arc::new(StringArray::from_iter_values(
                    (0..rows).map(|i| LINESTATUS[i % 2]),
                )),
            )
        };
        batches.push(RecordBatch::try_new(Arc::clone(&schema), vec![rf, ls, qty]).unwrap());
        done += rows;
    }
    (schema, batches)
}

async fn time_q(ctx: &SessionContext, label: &str, sql: &str, rounds: usize) {
    let mut ts = Vec::new();
    for _ in 0..rounds {
        let t = Instant::now();
        let b = ctx.sql(sql).await.expect("sql").collect().await.expect("run");
        ts.push(t.elapsed().as_secs_f64() * 1000.0);
        let _ = b.iter().map(|x| x.num_rows()).sum::<usize>();
    }
    ts.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!("  {label}: median {:.1}ms  [{}]", ts[rounds / 2], ts.iter().map(|x| format!("{x:.1}")).collect::<Vec<_>>().join(" "));
}

#[tokio::main]
async fn main() {
    let n: usize = std::env::var("DICT_ROWS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(6_000_000);
    let group_by = "SELECT l_returnflag, l_linestatus, SUM(l_quantity), COUNT(*) \
                    FROM lineitem GROUP BY l_returnflag, l_linestatus \
                    ORDER BY l_returnflag, l_linestatus";
    let filter_q = "SELECT COUNT(*) FROM lineitem WHERE l_returnflag = 'R'";

    for (label, dict_mode) in [("Utf8（现状=每值字符串）", false), ("Dictionary(Int8,Utf8)（S10 目标）", true)] {
        let (schema, batches) = build_lineitem(n, dict_mode);
        let mem = MemTable::try_new(schema, vec![batches]).expect("MemTable");
        let ctx = SessionContext::new();
        ctx.register_table("lineitem", Arc::new(mem)).expect("register");
        println!("═══ {label}（{n} 行）═══");
        // 1 轮预热 + 3 轮计时
        time_q(&ctx, "Q1形态 group-by(预热)", group_by, 1).await;
        time_q(&ctx, "Q1形态 group-by", group_by, 3).await;
        time_q(&ctx, "等值过滤 count", filter_q, 3).await;
    }
}
