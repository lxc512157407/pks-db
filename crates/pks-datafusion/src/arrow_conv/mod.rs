//! Arrow 类型转换层（纯函数，无副作用）
//!
//! 把 PKS 存储类型（`FieldType` / `CompactValue` / `Row`）映射到 Arrow 内存格式。
//! 建立在 `datafusion::arrow` re-export 之上，**不单独依赖 arrow crate**，杜绝版本错配。
//!
//! 设计：ColumnValue/CompactValue 与 Arrow 类型一一对应，按 `EntityDef` 字段类型选 builder。

// ===== 模块拆分（2026-09-26，自原 3938 行单文件按层拆出；测试模块原名单独成文件）=====
// 类型映射：FieldType↔Arrow DataType / EntityDef↔Schema 正反映射
mod schema;
// chunk 合并与裁剪：ColumnarChunk→RecordBatch、多 chunk 合并
mod chunk_merge;
// plan38 C 案谓词下推：ScanPredicate + chunk_live_rows 行级裁剪
mod predicate;
// plan32 G2 零拷贝：干净块共享列 Arc→Arrow 直通包装
mod builders_prim;
mod builders_var;
mod zero_copy;
// 行路径：Row/CompactValue → RecordBatch
mod rows_batch;
// Arrow → JSON/PKS 行输出（HTTP/外部响应）
mod to_json;
// PG 数组文本渲染（plan70 第二刀）：`{a,b}` 口径，runner/结果出口共享
mod pg_array_text;

pub use chunk_merge::*;
pub use predicate::*;
pub use rows_batch::*;
pub use schema::*;
pub use to_json::*;
pub use zero_copy::*;
pub use pg_array_text::*;
use builders_prim::*;
use builders_var::*;

// BATCH-104 §一：`iso_date_tests.rs` 自 2026-09-26 拆分落地后一直未挂
// `mod`，两条 iso_to_days 断言从未执行（孤儿测试文件）；随 days_to_iso
// 逆变换回归用例一并接线。
#[cfg(test)]
mod iso_date_tests;
