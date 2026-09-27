//! time_extract 家族测试（自 date_functions.rs 外置，1:1）。

#[cfg(test)]
#[cfg(all(test, feature = "datafusion-integration"))]
mod time_extract_family_tests {
    use crate::date_functions::mysql_family::mysql_date_family::{date_of, time_of, timestamp_of};

    #[test]
    fn time_of_datetime_form() {
        // datetime 抽时间部分
        assert_eq!(
            time_of(Some("1997-12-31 23:59:59.000001")),
            Some("23:59:59.000001".into())
        );
        // 小时 >23 → NULL（MySQL warning 语义）
        assert_eq!(time_of(Some("1997-12-31 25:59:59.000001")), None);
        // date-only → 00:00:00
        assert_eq!(time_of(Some("2001-12-01")), Some("00:00:00".into()));
    }

    #[test]
    fn time_of_pure_time_literal() {
        // 负宽时分秒原样（MySQL TIME 域 ±838h）
        assert_eq!(time_of(Some("-73:42:12")), Some("-73:42:12".into()));
        assert_eq!(time_of(Some("00:00:00")), Some("00:00:00".into()));
        assert_eq!(time_of(Some("-838:59:59")), Some("-838:59:59".into()));
        // 超 838h → NULL
        assert_eq!(time_of(Some("839:00:00")), None);
    }

    #[test]
    fn date_of_forms() {
        assert_eq!(
            date_of(Some("1997-12-31 23:59:59.000001")),
            Some("1997-12-31".into())
        );
        // 非法月 → NULL
        assert_eq!(date_of(Some("1997-13-31 23:59:59.000001")), None);
        // time-only → NULL
        assert_eq!(date_of(Some("23:59:59")), None);
    }

    #[test]
    fn timestamp_of_forms() {
        // 双参拼合（func_sapdb 主力形态）
        assert_eq!(
            timestamp_of(Some("2001-12-01"), Some("01:01:01.999999")),
            Some("2001-12-01 01:01:01.999999".into())
        );
        // 非法日期/时间 → NULL
        assert_eq!(timestamp_of(Some("2001-13-01"), Some("01:01:01.000001")), None);
        assert_eq!(timestamp_of(Some("2001-12-01"), Some("25:01:01")), None);
        // 单参：datetime 原样归一 / date-only 补 00:00:00
        assert_eq!(
            timestamp_of(Some("2001-12-01 01:01:01.000100"), None),
            Some("2001-12-01 01:01:01.000100".into())
        );
        assert_eq!(
            timestamp_of(Some("2001-12-01"), None),
            Some("2001-12-01 00:00:00".into())
        );
    }

    #[test]
    fn null_input_propagates() {
        assert_eq!(time_of(None), None);
        assert_eq!(date_of(None), None);
        assert_eq!(timestamp_of(None, None), None);
    }

    /// BATCH-49 评审回归钉：from_days 的 MySQL 天数序语义 + i32 域守卫
    /// （原 `epoch_days as i32` 对极端 n 静默截断产错值，修后域外→NULL）。
    #[test]
    fn from_days_of_forms() {
        use crate::date_functions::mysql_family::mysql_date_family::from_days_of;
        // MySQL 基准：TO_DAYS('1970-01-01')=719528；FROM_DAYS(730669)='2000-07-03'
        //（MySQL 官方文档示例值）
        assert_eq!(from_days_of(Some(719_528)), Some("1970-01-01".into()));
        assert_eq!(from_days_of(Some(730_669)), Some("2000-07-03".into()));
        assert_eq!(from_days_of(Some(0)), None); // 0000-01-01 前，低于 1600 支持下限
        // i32 域外（BATCH-49）：n 超域不再静默截断产错日期
        assert_eq!(from_days_of(Some(i64::from(i32::MAX) + 719_528 + 1)), None);
        assert_eq!(from_days_of(Some(i64::MIN)), None);
        assert_eq!(from_days_of(None), None);
    }
}
