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
