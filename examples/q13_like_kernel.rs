//! 二十四期判别：同一 StringArray 数据、同一 LikeExpr kernel，三个形态对拍——
//! (1) 非 null 大批（地板形态基准）
//! (2) 带 validity bitmap 但全非 null（怀疑我们的出口形态）
//! (3) 8192 行小批（PKS 物理块口径）
//! 判定 4× Filter 税差来自 validity / 批大小 / 还是别的（如 offsets 布局）。
use std::sync::Arc as StdArc;
use std::time::Instant;

use datafusion::arrow::array::{ArrayRef, Int64Array, StringArray};
use datafusion::arrow::datatypes::{Field as ArrowField, Schema as ArrowSchema};
use datafusion::arrow::record_batch::RecordBatch;
use datafusion::physical_expr::PhysicalExpr;
use datafusion::physical_expr::expressions::{Column, LikeExpr, Literal};

fn main() {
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
    let mut comments: Vec<String> = Vec::with_capacity(N);
    for _ in 0..N {
        let a = words[(rnd() % words.len() as u64) as usize];
        let b = words[(rnd() % words.len() as u64) as usize];
        comments.push(format!("{a} {b}"));
    }

    // NOT LIKE '%special%requests%' = !(contains "special" && 之后 contains "requests")
    let like: StdArc<LikeExpr> = StdArc::new(LikeExpr::new(
        true,                         // negated
        false,                        // case_insensitive
        StdArc::new(datafusion::physical_expr::expressions::Column::new("o_comment", 2)),
        StdArc::new(datafusion::physical_expr::expressions::Literal::new(
            datafusion::scalar::ScalarValue::Utf8(Some("%special%requests%".into())),
        )),
    ));

    let run = |label: &str, arrays: &[ArrayRef]| {
        let total: usize = arrays.iter().map(|a| a.len()).sum();
        let mut out = 0usize;
        let t = Instant::now();
        for c in arrays.iter() {
            // 每个 Array 自成一批（kernel 级，无执行计划开销）；附两个
            // dummy 整数列凑 schema（Column::new("o_comment", 2) 下标）
            let n = c.len();
            let dummy: ArrayRef = StdArc::new(Int64Array::from(vec![0i64; n]));
            let batch = RecordBatch::try_new(
                arrow_schema(),
                vec![StdArc::clone(&dummy), StdArc::clone(&dummy), StdArc::clone(c)],
            )
            .expect("batch");
            let pred = like.evaluate(&batch).expect("eval");
            let pred = match pred {
                datafusion::logical_expr::ColumnarValue::Array(a) => a,
                _ => panic!("scalar?"),
            };
            let pred = pred.as_any().downcast_ref::<datafusion::arrow::array::BooleanArray>().expect("bool");
            out += pred.true_count();
        }
        let ms = t.elapsed().as_secs_f64() * 1000.0;
        println!("{label}: {ms:.1}ms / {total} 行 / 通过 {out}");
    };

    // (1) 基准：非 null StringArray
    let base: Vec<ArrayRef> = comments
        .chunks(8192)
        .map(|c| StdArc::new(StringArray::from(c.to_vec())) as ArrayRef)
        .collect();
    run("基准 8192 批·非 null", &base);

    // (2) 同数据但构造带 validity（从 Option 包装再剥——全非 null 但 bitmap 存在）
    let with_validity: Vec<ArrayRef> = comments
        .chunks(8192)
        .map(|c| {
            let opts: Vec<Option<&str>> = c.iter().map(|s| Some(s.as_str())).collect();
            StdArc::new(StringArray::from(opts)) as ArrayRef
        })
        .collect();
    run("validity 批·全非 null", &with_validity);

    // (3) 65K 大批（地板口径）
    let big: Vec<ArrayRef> = comments
        .chunks(65536)
        .map(|c| StdArc::new(StringArray::from(c.to_vec())) as ArrayRef)
        .collect();
    run("65K 大批·非 null", &big);
}

fn arrow_schema() -> StdArc<ArrowSchema> {
    StdArc::new(ArrowSchema::new(vec![
        ArrowField::new("o_orderkey", datafusion::arrow::datatypes::DataType::Int64, false),
        ArrowField::new("o_custkey", datafusion::arrow::datatypes::DataType::Int64, false),
        ArrowField::new("o_comment", datafusion::arrow::datatypes::DataType::Utf8, true),
    ]))
}
