//! SQL 函数扩展 - 主模块
//!
//! 为新增的类型系统提供完整的SQL函数支持，通过子模块组织：
//! - Date/Timestamp 函数：DATE_ADD、DATE_SUB、DATE_FORMAT、NOW()、CURRENT_DATE
//! - Decimal 数学函数：精确计算、精度控制
//! - Enum 验证和比较函数
//! - Array 操作函数：ARRAY_LENGTH、ARRAY_GET、ARRAY_CONTAINS
//! - UUID 生成函数：GENERATE_UUID

// 重新导出各子模块的公共函数
use super::{array_enum_uuid_functions, date_functions, decimal_functions};

// 重新导出日期时间函数
pub use date_functions::{
    current_date_impl, date_add_impl, date_format_impl, date_sub_impl, now_impl,
};

// 重新导出Decimal数学函数
pub use decimal_functions::{
    decimal_add_impl, decimal_div_impl, decimal_mul_impl, decimal_sub_impl,
};

// 重新导出Array、Enum、UUID函数
pub use array_enum_uuid_functions::{
    array_contains_impl, array_get_impl, array_length_impl, generate_uuid_impl, is_valid_enum_impl,
};

#[cfg(feature = "datafusion-integration")]
use datafusion::logical_expr::ScalarUDF;

/// 🎯 创建SQL函数的UDF包装器
///
/// 注意：DataFusion 的 UDF API 在不同版本间可能发生变化
/// 此处实现基本的 UDF 注册，提供基础的 SQL 函数支持
#[cfg(feature = "datafusion-integration")]
pub fn create_date_add_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::date_add_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_date_sub_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::date_sub_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_date_format_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::date_format_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_now_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::now_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_current_date_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::current_date_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_decimal_add_udf() -> Result<ScalarUDF, String> {
    Ok(decimal_functions::decimal_add_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_decimal_sub_udf() -> Result<ScalarUDF, String> {
    Ok(decimal_functions::decimal_sub_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_decimal_mul_udf() -> Result<ScalarUDF, String> {
    Ok(decimal_functions::decimal_mul_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_decimal_div_udf() -> Result<ScalarUDF, String> {
    Ok(decimal_functions::decimal_div_udf())
}

/// round 覆盖 UDF：DF54 powi 因子溢出（scale>308 → inf → NaN），
/// 溢出域浮点输入透传原值，其余委托内置（math_functions.rs 模块文档）
#[cfg(feature = "datafusion-integration")]
pub fn create_round_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::round_udf())
}

/// typeof UDF（2026-09-13，DuckDB 语料 116 条）：DuckDB SQL 类型名口径
/// （BIGINT/VARCHAR/DECIMAL(p,s)/T[]…），DF 只有 arrow_typeof（Arrow 名）。
#[cfg(feature = "datafusion-integration")]
pub fn create_typeof_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::typeof_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_is_valid_enum_udf() -> Result<ScalarUDF, String> {
    Ok(array_enum_uuid_functions::is_valid_enum_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_array_length_udf() -> Result<ScalarUDF, String> {
    Ok(array_enum_uuid_functions::array_length_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_array_get_udf() -> Result<ScalarUDF, String> {
    Ok(array_enum_uuid_functions::array_get_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_array_contains_udf() -> Result<ScalarUDF, String> {
    Ok(array_enum_uuid_functions::array_contains_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_generate_uuid_udf() -> Result<ScalarUDF, String> {
    Ok(array_enum_uuid_functions::generate_uuid_udf())
}

#[cfg(all(test, feature = "datafusion-integration"))]
mod coverage_tests {
    //! plan41 批 22：functions.rs 首覆盖——UDF 工厂全员构造与命名。

    use super::*;
    use datafusion::logical_expr::ScalarUDFImpl;

    #[test]
    fn all_udf_factories_construct_with_names() {
        let cases: Vec<(fn() -> Result<ScalarUDF, String>, &str)> = vec![
            (create_date_add_udf, "date_add"),
            (create_date_sub_udf, "date_sub"),
            (create_date_format_udf, "date_format"),
            (create_now_udf, "now"),
            (create_current_date_udf, "current_date"),
            (create_decimal_add_udf, "decimal_add"),
            (create_decimal_sub_udf, "decimal_sub"),
            (create_decimal_mul_udf, "decimal_mul"),
            (create_decimal_div_udf, "decimal_div"),
            (create_round_udf, "round"),
            (create_typeof_udf, "typeof"),
            (create_is_valid_enum_udf, "is_valid_enum"),
            (create_array_length_udf, "array_length"),
            (create_array_get_udf, "array_get"),
            (create_array_contains_udf, "array_contains"),
            (create_generate_uuid_udf, "generate_uuid"),
        ];
        for (factory, expected_name) in cases {
            let udf = factory().unwrap_or_else(|e| panic!("{expected_name} 构造失败: {e}"));
            assert_eq!(udf.name(), expected_name, "UDF 命名契约");
        }
    }
}
