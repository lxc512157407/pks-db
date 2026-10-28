//! SQL 函数扩展 - 主模块
//!
//! 为新增的类型系统提供完整的SQL函数支持，通过子模块组织：
//! - Date/Timestamp 函数：DATE_ADD、DATE_SUB、DATE_FORMAT、NOW()、CURRENT_DATE
//! - Decimal 数学函数：精确计算、精度控制
//! - Enum 验证和比较函数
//! - Array 操作函数：ARRAY_LENGTH、ARRAY_GET、ARRAY_CONTAINS
//! - UUID 生成函数：GENERATE_UUID

// 重新导出各子模块的公共函数
use super::{
    array_enum_uuid_functions, date_functions, decimal_functions, jsonb_functions,
    jsonpath_functions, vector_sql_functions,
};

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

// 重新导出JSONB操作符面函数
pub use jsonb_functions::{
    json_contains_impl, json_get_impl, json_get_text_impl, json_path_get_impl,
    json_path_get_text_impl,
};

// 重新导出 pgvector SQL 面函数（plan60 §9.3.8）
pub use vector_sql_functions::{
    binary_quantize_impl, cosine_distance_impl, hamming_distance_impl, inner_product_impl,
    jaccard_distance_impl, l1_distance_impl, l2_distance_impl, l2_normalize_impl, l2_norm_impl,
    parse_vector_text, subvector_impl, to_bit_impl, to_halfvec_impl, to_sparsevec_impl,
    to_vector_dim_impl, to_vector_impl, vector_add_impl, vector_dims_impl, vector_div_impl,
    vector_mul_impl, vector_sub_impl,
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

// plan64 日期批续：PG isfinite（date/timestamp ±infinity 判定）
#[cfg(feature = "datafusion-integration")]
pub fn create_isfinite_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::isfinite_udf())
}

// MySQL 日期族（BATCH-13 第三批：datediff/timediff/makedate/maketime/addtime/subtime）
#[cfg(feature = "datafusion-integration")]
pub fn create_datediff_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::datediff_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_timediff_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::timediff_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_makedate_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::makedate_udf())
}

// BATCH-43：MySQL 日期三新员（语料战役 B41v2 三分法定矿）
#[cfg(feature = "datafusion-integration")]
pub fn create_from_days_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::from_days_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_sysdate_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::sysdate_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_curdate_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::curdate_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_maketime_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::maketime_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_addtime_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::addtime_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_subtime_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::subtime_udf())
}

// plan62 F-02② 日期函数批量收编（登记册 A 类 MySQL 日期族 ~100 条）
#[cfg(feature = "datafusion-integration")]
pub fn create_dayname_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::dayname_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_monthname_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::monthname_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_last_day_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::last_day_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_dayofweek_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::dayofweek_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_dayofyear_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::dayofyear_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_weekday_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::weekday_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_quarter_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::quarter_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_month_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::month_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_time_to_sec_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::time_to_sec_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_period_add_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::period_add_udf())
}

/// MySQL `time(x)`/`date(x)`/`timestamp(d[,t])`（BATCH-21）：
/// 日期时间抽取/拼合——func_sapdb 语料 `Invalid function` 17 条根因
#[cfg(feature = "datafusion-integration")]
pub fn create_time_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::time_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_date_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::date_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_timestamp_udf() -> Result<ScalarUDF, String> {
    Ok(date_functions::timestamp_udf())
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

/// hex UDF（BATCH-11 第二批，2026-09-21）：MySQL 口径十六进制编码
/// （整数→大写十六进制 / 字符串→逐字节十六进制；DF 只有 to_hex 小写）
#[cfg(feature = "datafusion-integration")]
pub fn create_hex_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::hex_udf())
}

/// unhex UDF（BATCH-16 第二批，2026-09-21）：MySQL 十六进制解码
/// （hex 串→字节串；奇数位前补 0；非法字符 NULL。DF 无此函数）
#[cfg(feature = "datafusion-integration")]
pub fn create_unhex_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::unhex_udf())
}

/// repeat UDF 覆盖（BATCH-16 第二批，2026-09-21）：DF 内置 repeat 类型严格
/// （拒 Int64/Binary）；MySQL 语义数字隐式转字符串。同名注册覆盖内置。
#[cfg(feature = "datafusion-integration")]
pub fn create_repeat_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::repeat_udf())
}

/// rpad/lpad UDF 覆盖（BATCH-17，2026-09-21）：DF 内置 rpad 负长度参数
/// capacity overflow panic；MySQL 语义负长度→空串。同名注册覆盖内置。
#[cfg(feature = "datafusion-integration")]
pub fn create_rpad_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::pad_udf(
        crate::math_functions::PadKind::Right,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn create_lpad_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::pad_udf(
        crate::math_functions::PadKind::Left,
    ))
}

/// bin UDF（BATCH-11 第二批，2026-09-21）：MySQL 口径二进制字符串
#[cfg(feature = "datafusion-integration")]
pub fn create_bin_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::bin_udf())
}

/// insert UDF（BATCH-12 第二批，2026-09-21）：MySQL insert(str,pos,len,newstr)
#[cfg(feature = "datafusion-integration")]
pub fn create_insert_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::insert_udf())
}

/// if UDF（BATCH-13 第二批，2026-09-21）：MySQL if(cond, then, else)
#[cfg(feature = "datafusion-integration")]
pub fn create_if_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::if_udf())
}

/// truncate UDF（BATCH-13 第二批，2026-09-21）：MySQL truncate(x, d)
#[cfg(feature = "datafusion-integration")]
pub fn create_truncate_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::truncate_udf())
}

/// etag UDF（BATCH-28，2026-09-22）：MySQL HeatWave 列指纹函数（确定性哈希）
#[cfg(feature = "datafusion-integration")]
pub fn create_etag_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::etag_udf())
}

/// like_range_min/max UDF（BATCH-28，2026-09-22）：MySQL 模式范围扫描边界
#[cfg(feature = "datafusion-integration")]
pub fn create_like_range_min_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::like_range_min_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_like_range_max_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::like_range_max_udf())
}

/// match_against UDF（BATCH-29，2026-09-23）：MySQL MATCH...AGAINST 全文检索
#[cfg(feature = "datafusion-integration")]
pub fn create_match_against_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::match_against_udf())
}

/// format UDF（BATCH-29，2026-09-23）：MySQL FORMAT(x, d) 千分位格式化
#[cfg(feature = "datafusion-integration")]
pub fn create_format_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::format_udf())
}

/// ST_* 空间函数族（BATCH-32）：构造族/AsText/谓词族最小收编
#[cfg(feature = "datafusion-integration")]
pub fn create_st_geom_from_text_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::st_geom_from_text_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_st_point_from_text_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::st_point_from_text_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_st_polygon_from_text_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::st_polygon_from_text_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_st_as_text_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::st_as_text_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_st_within_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::st_within_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_st_disjoint_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::st_disjoint_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_spatial_ctor_point_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::spatial_ctor_point_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_spatial_ctor_linestring_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::spatial_ctor_linestring_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_spatial_ctor_polygon_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::spatial_ctor_polygon_udf())
}

/// locate UDF（BATCH-13 第一批，2026-09-21）：MySQL locate(substr, str)
#[cfg(feature = "datafusion-integration")]
pub fn create_locate_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::locate_udf())
}

/// mod UDF（BATCH-13 第一批，2026-09-21）：MySQL mod(a, b)
#[cfg(feature = "datafusion-integration")]
pub fn create_mod_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::mod_udf())
}

// plan70 ①：PG 内置布尔等值/不等值函数（boolean.slt 直接调用，支撑 `=`/`<>`）
#[cfg(feature = "datafusion-integration")]
pub fn create_booleq_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::booleq_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_boolne_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::boolne_udf())
}

// plan70 ①：PG range / multirange 构造函数（range 617 桶 Invalid function 子集）。
// 此前未注册 → Invalid function；实现为返回 canonical range 文本。
#[cfg(feature = "datafusion-integration")]
pub fn create_int4range_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::int4range_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_int8range_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::int8range_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_numrange_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::numrange_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_daterange_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::daterange_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_tsrange_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::tsrange_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_tstzrange_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::tstzrange_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_textrange_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::textrange_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_int4multirange_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::int4multirange_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_int8multirange_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::int8multirange_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_nummultirange_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::nummultirange_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_datemultirange_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::datemultirange_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_tstzmultirange_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::tstzmultirange_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_textmultirange_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::textmultirange_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_range_merge_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::range_merge_udf())
}

// plan71（BATCH-144 P0）：range 界函数六件 + 谓词三件（zz_rg mini 锚）
#[cfg(feature = "datafusion-integration")]
pub fn create_range_lower_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::range_lower_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_range_upper_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::range_upper_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_range_lower_inc_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::range_lower_inc_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_range_upper_inc_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::range_upper_inc_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_range_isempty_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::range_isempty_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_range_contains_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::range_contains_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_range_contained_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::range_contained_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_range_overlap_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::range_overlap_udf())
}
// plan71 P0-③：集合运算/相邻函数族
#[cfg(feature = "datafusion-integration")]
pub fn create_range_adjacent_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::range_adjacent_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_range_union_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::range_union_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_range_intersect_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::range_intersect_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_range_minus_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::range_minus_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_range_strictly_left_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::range_strictly_left_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_range_not_extend_right_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::range_not_extend_right_udf())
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

/// JSONB 操作符面（`->`/`->>`/`#>`/`#>>`/`@>`/`<@`）→ UDF（handoff ②）。
#[cfg(feature = "datafusion-integration")]
pub fn create_json_get_udf() -> Result<ScalarUDF, String> {
    Ok(jsonb_functions::json_get_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_json_get_text_udf() -> Result<ScalarUDF, String> {
    Ok(jsonb_functions::json_get_text_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_json_path_get_udf() -> Result<ScalarUDF, String> {
    Ok(jsonb_functions::json_path_get_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_json_path_get_text_udf() -> Result<ScalarUDF, String> {
    Ok(jsonb_functions::json_path_get_text_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_json_contains_udf() -> Result<ScalarUDF, String> {
    Ok(jsonb_functions::json_contains_udf())
}

/// plan62 F-01：jsonb_set/jsonb_insert（jsonb_set 20 / jsonb_insert 21 指纹面）
#[cfg(feature = "datafusion-integration")]
pub fn create_jsonb_set_udf() -> Result<ScalarUDF, String> {
    Ok(jsonb_functions::jsonb_set_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_jsonb_insert_udf() -> Result<ScalarUDF, String> {
    Ok(jsonb_functions::jsonb_insert_udf())
}

/// PG jsonpath 函数族（plan63 批 C，2026-10-16）：jsonb_path_query/
/// query_array/query_first/exists/match 五 UDF。命名参数（`silent =>` /
/// `vars =>`）由 df_jsonop 转写层剥成位置参数（DF55 的 resolve 机制不支持
/// 跳过中间可选参，见 df_jsonop.rs 剥壳注记）。
#[cfg(feature = "datafusion-integration")]
pub fn create_jsonb_path_query_udf() -> Result<ScalarUDF, String> {
    Ok(jsonpath_functions::jsonb_path_query_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_jsonb_path_query_array_udf() -> Result<ScalarUDF, String> {
    Ok(jsonpath_functions::jsonb_path_query_array_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_jsonb_path_query_first_udf() -> Result<ScalarUDF, String> {
    Ok(jsonpath_functions::jsonb_path_query_first_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_jsonb_path_exists_udf() -> Result<ScalarUDF, String> {
    Ok(jsonpath_functions::jsonb_path_exists_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_jsonb_path_match_udf() -> Result<ScalarUDF, String> {
    Ok(jsonpath_functions::jsonb_path_match_udf())
}

/// `@?` / `@@` 操作符内部 UDF（plan63 批 D）：吞软错口径，仅 df_jsonop
/// 改写消费（不进用户函数名空间语义，但需注册进 DF 会话才可解析）。
#[cfg(feature = "datafusion-integration")]
pub fn create_jsonpath_op_exists_udf() -> Result<ScalarUDF, String> {
    Ok(jsonpath_functions::jsonpath_op_exists_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_jsonpath_op_match_udf() -> Result<ScalarUDF, String> {
    Ok(jsonpath_functions::jsonpath_op_match_udf())
}

/// `jsonb_build_object`（plan63 批 D+，全语料 51 处）：key/value 交替 →
/// PG jsonb 对象文本。
#[cfg(feature = "datafusion-integration")]
pub fn create_jsonb_build_object_udf() -> Result<ScalarUDF, String> {
    Ok(jsonpath_functions::jsonb_build_object_udf())
}

/// `json_build_object`（plan63 批 F）：PG json 类型口径（插入序 + `" : "`）。
#[cfg(feature = "datafusion-integration")]
pub fn create_json_build_object_udf() -> Result<ScalarUDF, String> {
    Ok(jsonpath_functions::json_build_object_udf())
}

/// `json_build_array`（plan70 byte-span 清偿，json.slt:1555）：PG json 类型
/// 口径（合法 JSON 文本原样透传 + `", "` 分隔），与 jsonb_build_array 两种
/// 类型语义不可别名复用（拆分的另一半在 external.rs 注册面）。
#[cfg(feature = "datafusion-integration")]
pub fn create_json_build_array_udf() -> Result<ScalarUDF, String> {
    Ok(jsonpath_functions::json_build_array_udf())
}

/// 批 G+：json/jsonb 标量函数族七件（typeof/to_json(b)/strip_nulls(b)/
/// object(b)/pretty，json/jsonb.slt ~70 条）。
#[cfg(feature = "datafusion-integration")]
pub fn create_jsonb_typeof_udf() -> Result<ScalarUDF, String> {
    Ok(jsonb_functions::jsonb_typeof_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_to_json_udf() -> Result<ScalarUDF, String> {
    Ok(jsonb_functions::to_json_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_to_jsonb_udf() -> Result<ScalarUDF, String> {
    Ok(jsonb_functions::to_jsonb_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_json_strip_nulls_udf() -> Result<ScalarUDF, String> {
    Ok(jsonb_functions::json_strip_nulls_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_jsonb_strip_nulls_udf() -> Result<ScalarUDF, String> {
    Ok(jsonb_functions::jsonb_strip_nulls_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_json_object_udf() -> Result<ScalarUDF, String> {
    Ok(jsonb_functions::json_object_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_jsonb_object_udf() -> Result<ScalarUDF, String> {
    Ok(jsonb_functions::jsonb_object_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_jsonb_pretty_udf() -> Result<ScalarUDF, String> {
    Ok(jsonb_functions::jsonb_pretty_udf())
}

/// pgvector SQL 面（plan60 §9.3.8）：cast/距离/算术 UDF 包装器簇。
#[cfg(feature = "datafusion-integration")]
pub fn create_to_vector_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::to_vector_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_to_vector_dim_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::to_vector_dim_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_to_halfvec_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::to_halfvec_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_to_sparsevec_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::to_sparsevec_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_to_bit_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::to_bit_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_l2_distance_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::l2_distance_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_cosine_distance_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::cosine_distance_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_inner_product_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::inner_product_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_l1_distance_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::l1_distance_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_hamming_distance_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::hamming_distance_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_jaccard_distance_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::jaccard_distance_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_l2_norm_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::l2_norm_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_norm_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_norm_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_l2_normalize_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::l2_normalize_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_dims_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_dims_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_subvector_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::subvector_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_binary_quantize_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::binary_quantize_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_add_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_add_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_sub_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_sub_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_mul_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_mul_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_div_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_div_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_cmp_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_cmp_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_halfvec_cmp_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::halfvec_cmp_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_sparsevec_cmp_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::sparsevec_cmp_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_to_vector_list_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::to_vector_list_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_to_halfvec_list_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::to_halfvec_list_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_to_sparsevec_list_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::to_sparsevec_list_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_to_vector_array_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::to_vector_array_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_avg_of_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_avg_of_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_sum_of_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_sum_of_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_to_pg_array_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::to_pg_array_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_l2_normalize_sparse_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::l2_normalize_sparse_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_negative_inner_product_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::negative_inner_product_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_halfvec_avg_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::halfvec_avg_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_halfvec_accum_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::halfvec_accum_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_halfvec_combine_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::halfvec_combine_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_halfvec_sum_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::halfvec_sum_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_array_fill_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::array_fill_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_l2_normalize_half_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::l2_normalize_half_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_lt_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_lt_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_le_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_le_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_eq_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_eq_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_ne_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_ne_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_ge_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_ge_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_gt_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_gt_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_concat_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_concat_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_accum_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_accum_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_combine_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_combine_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_avg_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_avg_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_vector_sum_udf() -> Result<ScalarUDF, String> {
    Ok(vector_sql_functions::vector_sum_udf())
}

/// MySQL `GET_LOCK(name, timeout)`（③ 收编，2026-10-08）：进程级简化咨询锁，
/// 返回 1=获取 / 0=争用 / NULL=非法入参。
#[cfg(feature = "datafusion-integration")]
pub fn create_get_lock_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::get_lock_udf())
}

/// MySQL `RELEASE_LOCK(name)`（③ 收编，2026-10-08）：返回 1=释放 / 0=未持。
#[cfg(feature = "datafusion-integration")]
pub fn create_release_lock_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::release_lock_udf())
}

/// MySQL `EXTRACTVALUE(xml, xpath)`（③ 收编，2026-10-08）：受限 XPath 文本抽取。
#[cfg(feature = "datafusion-integration")]
pub fn create_extractvalue_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::extractvalue_udf())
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
            (create_json_get_udf, "json_get"),
            (create_json_get_text_udf, "json_get_text"),
            (create_json_path_get_udf, "json_path_get"),
            (create_json_path_get_text_udf, "json_path_get_text"),
            (create_json_contains_udf, "json_contains"),
            (create_jsonb_set_udf, "jsonb_set"),
            (create_jsonb_insert_udf, "jsonb_insert"),
            (create_jsonb_path_query_udf, "jsonb_path_query"),
            (create_jsonb_path_query_array_udf, "jsonb_path_query_array"),
            (create_jsonb_path_query_first_udf, "jsonb_path_query_first"),
            (create_jsonb_path_exists_udf, "jsonb_path_exists"),
            (create_jsonb_path_match_udf, "jsonb_path_match"),
            (create_if_udf, "if"),
            (create_truncate_udf, "truncate"),
            (create_etag_udf, "etag"),
            (create_like_range_min_udf, "like_range_min"),
            (create_like_range_max_udf, "like_range_max"),
            (create_match_against_udf, "match_against"),
            (create_format_udf, "format"),
            (create_st_geom_from_text_udf, "st_geomfromtext"),
            (create_st_point_from_text_udf, "st_pointfromtext"),
            (create_st_polygon_from_text_udf, "st_polygonfromtext"),
            (create_st_as_text_udf, "st_astext"),
            (create_st_within_udf, "st_within"),
            (create_st_disjoint_udf, "st_disjoint"),
            (create_spatial_ctor_point_udf, "point"),
            (create_spatial_ctor_linestring_udf, "linestring"),
            (create_spatial_ctor_polygon_udf, "polygon"),
            (create_locate_udf, "locate"),
            (create_mod_udf, "mod"),
            (create_insert_udf, "insert"),
            (create_hex_udf, "hex"),
            (create_unhex_udf, "unhex"),
            (create_repeat_udf, "repeat"),
            (create_rpad_udf, "rpad"),
            (create_lpad_udf, "lpad"),
            (create_bin_udf, "bin"),
            (create_datediff_udf, "datediff"),
            (create_timediff_udf, "timediff"),
            (create_makedate_udf, "makedate"),
            (create_maketime_udf, "maketime"),
            (create_addtime_udf, "addtime"),
            (create_subtime_udf, "subtime"),
            (create_time_udf, "time"),
            (create_date_udf, "date"),
            (create_timestamp_udf, "timestamp"),
            (create_get_lock_udf, "get_lock"),
            (create_release_lock_udf, "release_lock"),
            (create_extractvalue_udf, "extractvalue"),
        ];
        for (factory, expected_name) in cases {
            let udf = factory().unwrap_or_else(|e| panic!("{expected_name} 构造失败: {e}"));
            assert_eq!(udf.name(), expected_name, "UDF 命名契约");
        }
    }
}

// plan71 零查询解锁⑫：PG 几何算符 UDF（@-@/?|/?-/@@/##/<-> 文本改写目标）。
#[cfg(feature = "datafusion-integration")]
pub fn create_geometry_length_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::geometry_length_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_geometry_center_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::geometry_center_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_geometry_is_vertical_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::geometry_is_vertical_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_geometry_is_horizontal_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::geometry_is_horizontal_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_geometry_distance_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::geometry_distance_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_geometry_closest_point_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::geometry_closest_point_udf())
}

// plan71 零查询解锁⑫扩展：box 比较算子/尺寸 UDF。
#[cfg(feature = "datafusion-integration")]
pub fn create_geometry_box_compare_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::geometry_box_compare_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_geometry_height_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::geometry_height_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_geometry_width_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::geometry_width_udf())
}

#[cfg(feature = "datafusion-integration")]
pub fn create_range_strictly_right_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::range_strictly_right_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_range_not_extend_left_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::range_not_extend_left_udf())
}

// plan71 零查询解锁⑮③：ts_lexize/to_tsquery 轻量 UDF（Invalid function
// 83 条；值级词干化留批——全文检索子系统）。
#[cfg(feature = "datafusion-integration")]
pub fn create_to_tsquery_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::to_tsquery_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_ts_lexize_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::ts_lexize_udf())
}

// plan71 零查询解锁⑰：类型构造函数/杂项 UDF（box 43 / name 14 / circle
// 5 / pg_size_pretty 6，分类台账 full20）。
#[cfg(feature = "datafusion-integration")]
pub fn create_box_ctor_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::box_ctor_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_circle_ctor_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::circle_ctor_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_name_ctor_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::name_ctor_udf())
}
#[cfg(feature = "datafusion-integration")]
pub fn create_pg_size_pretty_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::pg_size_pretty_udf())
}

/// strict_double UDF（BATCH-142 §三②收口）：MySQL 严格模式写路径串数值
/// 化——非数值文本报 1292（UPDATE/DELETE WHERE 隐转对齐；SELECT 保持
/// COALESCE 宽松）。见 math_functions/strict_double.rs。
#[cfg(feature = "datafusion-integration")]
pub fn create_strict_double_udf() -> Result<ScalarUDF, String> {
    Ok(crate::math_functions::strict_double_udf())
}
