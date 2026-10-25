//! MySQL 日期家族入口构造器（自 date_functions.rs 1:1 下沉）。

#[cfg(feature = "datafusion-integration")]
use datafusion::arrow::datatypes::{DataType, TimeUnit};
#[cfg(feature = "datafusion-integration")]
use datafusion::common::{DataFusionError, Result};
#[cfg(feature = "datafusion-integration")]
use datafusion::logical_expr::{
    ColumnarValue, ScalarFunctionArgs, ScalarUDF, ScalarUDFImpl, Signature, Volatility,
};
#[cfg(feature = "datafusion-integration")]
use datafusion::scalar::ScalarValue;
#[cfg(feature = "datafusion-integration")]
use std::sync::Arc;

// Helper function to convert ColumnarValue to ScalarValue


#[cfg(feature = "datafusion-integration")]
use super::mysql_family::MysqlDateFamilyUdf;
#[cfg(feature = "datafusion-integration")]
use crate::date_functions::DateFamilyRet;

#[cfg(feature = "datafusion-integration")]
pub fn datediff_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "datediff",
        DateFamilyRet::Int64,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn timediff_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "timediff",
        DateFamilyRet::Utf8,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn makedate_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "makedate",
        DateFamilyRet::Utf8,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn maketime_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "maketime",
        DateFamilyRet::Utf8,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn addtime_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "addtime",
        DateFamilyRet::Utf8,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn subtime_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "subtime",
        DateFamilyRet::Utf8,
    ))
}

// BATCH-43：MySQL 日期三新员（语料战役 B41v2 三分法定矿）
#[cfg(feature = "datafusion-integration")]
pub fn from_days_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "from_days",
        DateFamilyRet::Utf8,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn sysdate_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "sysdate",
        DateFamilyRet::Utf8,
    ))
}

#[cfg(feature = "datafusion-integration")]
pub fn curdate_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "curdate",
        DateFamilyRet::Utf8,
    ))
}

/// MySQL `time(x)`（BATCH-21）：取时间部分（±838h 宽时分秒、微秒精度）
#[cfg(feature = "datafusion-integration")]
pub fn time_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new("time", DateFamilyRet::Utf8))
}

/// MySQL `date(x)`（BATCH-21）：取日期部分
#[cfg(feature = "datafusion-integration")]
pub fn date_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new("date", DateFamilyRet::Utf8))
}

/// MySQL `timestamp(d[, t])`（BATCH-21）：date(+time) 拼 datetime
#[cfg(feature = "datafusion-integration")]
pub fn timestamp_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new(
        "timestamp",
        DateFamilyRet::Utf8,
    ))
}

// ── plan62 F-02② 日期函数批量收编（登记册 A 类 MySQL 日期族 ~100 条）──

#[cfg(feature = "datafusion-integration")]
pub fn dayname_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new("dayname", DateFamilyRet::Utf8))
}

#[cfg(feature = "datafusion-integration")]
pub fn monthname_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new("monthname", DateFamilyRet::Utf8))
}

#[cfg(feature = "datafusion-integration")]
pub fn last_day_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new("last_day", DateFamilyRet::Utf8))
}

#[cfg(feature = "datafusion-integration")]
pub fn dayofweek_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new("dayofweek", DateFamilyRet::Int64))
}

#[cfg(feature = "datafusion-integration")]
pub fn dayofyear_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new("dayofyear", DateFamilyRet::Int64))
}

#[cfg(feature = "datafusion-integration")]
pub fn weekday_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new("weekday", DateFamilyRet::Int64))
}

#[cfg(feature = "datafusion-integration")]
pub fn quarter_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new("quarter", DateFamilyRet::Int64))
}

/// month()：月份 1-12（BATCH-140 对拍缺口 #1——year/day 在而 month 缺，
/// 注册面按批次演进漏了对 mysql 全集对账）。
#[cfg(feature = "datafusion-integration")]
pub fn month_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new("month", DateFamilyRet::Int64))
}

#[cfg(feature = "datafusion-integration")]
pub fn time_to_sec_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new("time_to_sec", DateFamilyRet::Int64))
}

#[cfg(feature = "datafusion-integration")]
pub fn period_add_udf() -> ScalarUDF {
    ScalarUDF::new_from_impl(MysqlDateFamilyUdf::new("period_add", DateFamilyRet::Int64))
}
