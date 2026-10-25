//! MysqlDateFamilyUdf::name 大匹配臂（自 date_functions.rs 1:1 下沉）。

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


use crate::date_functions::{DateFamilyRet, MysqlDateFamilyUdf};

#[cfg(feature = "datafusion-integration")]
use crate::date_functions::target_days_to_ymd;

impl ScalarUDFImpl for MysqlDateFamilyUdf {
    fn name(&self) -> &str {
        self.name
    }
    fn signature(&self) -> &Signature {
        &self.signature
    }
    fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
        Ok(match self.ret {
            DateFamilyRet::Int64 => DataType::Int64,
            DateFamilyRet::Utf8 => DataType::Utf8,
        })
    }
    fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
        let arity = self.expected_arity();
        if !arity.contains(&args.args.len()) {
            return Err(DataFusionError::Execution(format!(
                "{}() requires {:?} arguments, got {}",
                self.name,
                arity,
                args.args.len()
            )));
        }
        use datafusion::arrow::array::{Int64Array, StringArray};
        use crate::date_functions::{
            addsubtime_of, date_of, datediff_of, dayname_of, dayofweek_of, dayofyear_of,
            from_days_of, last_day_of, makedate_of, maketime_of, materialize_rows,
            month_of, monthname_of, period_add_of, quarter_of, sv_to_i64, sv_to_string, time_of,
            time_to_sec_of, timediff_of, timestamp_of, weekday_of,
        };
        let rows = materialize_rows(&args)?;
        let len = if rows.is_empty() { 1 } else { rows[0].len() };
        match self.ret {
            DateFamilyRet::Int64 => {
                // Int64 出参族：datediff + plan62 F-02② 数值日期函数
                let mut outs: Vec<Option<i64>> = Vec::with_capacity(len);
                for i in 0..len {
                    let a = sv_to_string(&rows[0][i]);
                    let b = if rows.len() > 1 {
                        sv_to_string(&rows[1][i])
                    } else {
                        None
                    };
                    let out = match self.name {
                        "datediff" => datediff_of(a.as_deref(), b.as_deref()),
                        "dayofweek" => dayofweek_of(a.as_deref()),
                        "dayofyear" => dayofyear_of(a.as_deref()),
                        "weekday" => weekday_of(a.as_deref()),
                        "month" => month_of(a.as_deref()),
                        "time_to_sec" => time_to_sec_of(a.as_deref()),
                        "period_add" => {
                            period_add_of(sv_to_i64(&rows[0][i]), sv_to_i64(&rows[1][i]))
                        }
                        _ => datediff_of(a.as_deref(), b.as_deref()),
                    };
                    outs.push(out);
                }
                Ok(ColumnarValue::Array(Arc::new(Int64Array::from(outs))))
            }
            DateFamilyRet::Utf8 => {
                let mut outs: Vec<Option<String>> = Vec::with_capacity(len);
                for i in 0..len {
                    let out = match self.name {
                        "timediff" => {
                            let a = sv_to_string(&rows[0][i]);
                            let b = if rows.len() > 1 {
                                sv_to_string(&rows[1][i])
                            } else {
                                None
                            };
                            timediff_of(a.as_deref(), b.as_deref())
                        }
                        // plan62 F-02②：dayname/monthname/last_day（Utf8 出参族）
                        "dayname" => dayname_of(sv_to_string(&rows[0][i]).as_deref()),
                        "monthname" => monthname_of(sv_to_string(&rows[0][i]).as_deref()),
                        "last_day" => last_day_of(sv_to_string(&rows[0][i]).as_deref()),
                        "makedate" => {
                            let y = sv_to_i64(&rows[0][i]);
                            let d = if rows.len() > 1 {
                                sv_to_i64(&rows[1][i])
                            } else {
                                None
                            };
                            makedate_of(y, d)
                        }
                        // BATCH-43：from_days(n)（MySQL 天数序 → 日期）
                        "from_days" => {
                            let n = sv_to_i64(&rows[0][i]);
                            from_days_of(n)
                        }
                        // BATCH-43：sysdate()——本进程墙钟（MySQL 语义=语句
                        // 执行时刻；与 NOW() 的固定语句开始时刻在 SLT 断言
                        // 面无差，NOW()-SYSDATE() 恒 0 级断言即 sleep(1) 场景
                        // 专属，语料该面本就 error 标签）。输出对齐 family 的
                        // Utf8 文本通道：'YYYY-MM-DD hh:mm:ss'。
                        "sysdate" => {
                            use std::time::{SystemTime, UNIX_EPOCH};
                            let secs = SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .map(|d| d.as_secs() as i64)
                                .unwrap_or(0);
                            let days = (secs.div_euclid(86_400)) as i32;
                            let rem = secs.rem_euclid(86_400);
                            match target_days_to_ymd(days) {
                                Ok((y, m, d)) => Some(format!(
                                    "{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}",
                                    rem / 3600,
                                    (rem % 3600) / 60,
                                    rem % 60
                                )),
                                Err(_) => None,
                            }
                        }
                        // BATCH-43：curdate()——当日日期文本（'YYYY-MM-DD'）
                        "curdate" => {
                            use std::time::{SystemTime, UNIX_EPOCH};
                            let secs = SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .map(|d| d.as_secs() as i64)
                                .unwrap_or(0);
                            let days = (secs.div_euclid(86_400)) as i32;
                            match target_days_to_ymd(days) {
                                Ok((y, m, d)) => {
                                    Some(format!("{y:04}-{m:02}-{d:02}"))
                                }
                                Err(_) => None,
                            }
                        }
                        "maketime" => {
                            let h = sv_to_i64(&rows[0][i]);
                            let m = if rows.len() > 1 {
                                sv_to_i64(&rows[1][i])
                            } else {
                                None
                            };
                            let s = if rows.len() > 2 {
                                sv_to_i64(&rows[2][i])
                            } else {
                                None
                            };
                            maketime_of(h, m, s)
                        }
                        "addtime" | "subtime" => {
                            let sign = if self.name == "addtime" { 1 } else { -1 };
                            let a = sv_to_string(&rows[0][i]);
                            let b = if rows.len() > 1 {
                                sv_to_string(&rows[1][i])
                            } else {
                                None
                            };
                            addsubtime_of(a.as_deref(), b.as_deref(), sign)
                        }
                        "time" => time_of(sv_to_string(&rows[0][i]).as_deref()),
                        "date" => date_of(sv_to_string(&rows[0][i]).as_deref()),
                        "timestamp" => {
                            let d = sv_to_string(&rows[0][i]);
                            let t = if rows.len() > 1 {
                                sv_to_string(&rows[1][i])
                            } else {
                                None
                            };
                            timestamp_of(d.as_deref(), t.as_deref())
                        }
                        _ => {
                            return Err(DataFusionError::Execution(format!(
                                "mysql_date_family: unknown function {}",
                                self.name
                            )))
                        }
                    };
                    outs.push(out);
                }
                Ok(ColumnarValue::Array(Arc::new(StringArray::from(outs))))
            }
        }
    }
}

impl std::fmt::Debug for MysqlDateFamilyUdf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MysqlDateFamilyUdf")
            .field("name", &self.name)
            .finish()
    }
}

#[cfg(feature = "datafusion-integration")]
impl PartialEq for MysqlDateFamilyUdf {
    fn eq(&self, other: &Self) -> bool {
        self.name == other.name && self.ret == other.ret
    }
}

#[cfg(feature = "datafusion-integration")]
impl Eq for MysqlDateFamilyUdf {}

impl std::hash::Hash for MysqlDateFamilyUdf {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.name.hash(state);
    }
}
