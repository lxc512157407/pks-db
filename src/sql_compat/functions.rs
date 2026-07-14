//! SQL 函数扩展 - 主模块
//!
//! 为新增的类型系统提供完整的SQL函数支持，通过子模块组织：
//! - Date/Timestamp 函数：DATE_ADD、DATE_SUB、DATE_FORMAT、NOW()、CURRENT_DATE
//! - Decimal 数学函数：精确计算、精度控制
//! - Enum 验证和比较函数
//! - Array 操作函数：ARRAY_LENGTH、ARRAY_GET、ARRAY_CONTAINS
//! - UUID 生成函数：GENERATE_UUID

// 重新导出各子模块的公共函数
pub mod date_functions;
pub mod decimal_functions;
pub mod array_enum_uuid_functions;

// 重新导出日期时间函数
pub use date_functions::{
    date_add_impl, date_format_impl, current_date_impl, now_impl, date_sub_impl,
};

// 重新导出Decimal数学函数
pub use decimal_functions::{
    decimal_add_impl, decimal_sub_impl, decimal_mul_impl, decimal_div_impl,
};

// 重新导出Array、Enum、UUID函数
pub use array_enum_uuid_functions::{
    is_valid_enum_impl, array_length_impl, array_get_impl, array_contains_impl,
    generate_uuid_impl,
};

#[cfg(feature = "datafusion-integration")]
use datafusion::logical_expr::ScalarUDF;

/// 🎯 创建SQL函数的UDF包装器
///
/// 注意：DataFusion 的 UDF API 在不同版本间可能发生变化
/// 此处暂时返回错误，待确认正确的 API 后再实现
#[cfg(feature = "datafusion-integration")]
pub fn create_date_add_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_date_sub_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_date_format_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_now_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_current_date_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_decimal_add_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_decimal_sub_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_decimal_mul_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_decimal_div_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_is_valid_enum_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_array_length_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_array_get_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_array_contains_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_generate_uuid_udf() -> Result<ScalarUDF, String> {
    Err("UDF creation not yet implemented".to_string())
}
