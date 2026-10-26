//! BATCH-141 定层探针：Utf8 函数列 + 中文字面量列同句 → 字面量列 Latin-1
//! 宽化（E4B8AD → C3A4C2B8C2AD）。纯 DF SessionContext（无 pks 装配）——
//! 若复现则 DF 上游问题；若正常则我们的覆写/装配层。

use datafusion::prelude::*;

async fn col(ctx: &SessionContext, sql: &str, idx: usize) -> String {
    let df = ctx.sql(sql).await.unwrap();
    let batches = df.collect().await.unwrap();
    let a = batches[0].column(idx).as_any().downcast_ref::<datafusion::arrow::array::StringArray>().unwrap();
    format!("{:02X?}", a.value(0).as_bytes().to_vec())
}

#[tokio::test]
async fn utf8_fn_column_vs_multibyte_literal() {
    let ctx = SessionContext::new();
    // 无函数列（对照）
    let plain = col(&ctx, "SELECT '中文'", 0).await;
    assert_eq!(plain, "[E4, B8, AD, E6, 96, 87]", "纯字面量应为原字节");
    // Utf8 返回函数列同句
    let mixed = col(&ctx, "SELECT upper('ab'), '中文'", 1).await;
    assert_eq!(mixed, "[E4, B8, AD, E6, 96, 87]", "函数列不应污染字面量列——BATCH-141 复现锚");
    // 数值返回函数列（对照）
    let numeric = col(&ctx, "SELECT length('abc'), '中文'", 1).await;
    assert_eq!(numeric, "[E4, B8, AD, E6, 96, 87]");
}
