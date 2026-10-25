//! MySQL 日期家族测试（自 date_functions.rs 外置，1:1）。

#[cfg(test)]
#[cfg(all(test, feature = "datafusion-integration"))]
mod mysql_date_family_tests {
    use crate::date_functions::mysql_family::mysql_date_family::{
        addsubtime_of, datediff_of, makedate_of, maketime_of, timediff_of,
    };

    #[test]
    fn datediff_basic() {
        assert_eq!(
            datediff_of(Some("1997-12-31 23:59:59"), Some("1997-12-30")),
            Some(1)
        );
        assert_eq!(
            datediff_of(Some("1997-11-30 23:59:59"), Some("1997-12-31")),
            Some(-31)
        );
        // 无效日期 11-31 → NULL（MySQL 无 ALLOW_INVALID_DATES 时报错，此处取 NULL 宽容口径）
        assert_eq!(
            datediff_of(Some("1997-11-31 23:59:59"), Some("1997-12-31")),
            None
        );
        // NULL 参数 → NULL
        assert_eq!(datediff_of(Some("1997-11-30 23:59:59"), None), None);
    }

    #[test]
    fn timediff_basic() {
        // 1995-12-31 → 1997-01-01 跨 367 天（1996 闰年 366 + 1）= 8808h − 1μs
        assert_eq!(
            timediff_of(
                Some("1997-01-01 23:59:59.000001"),
                Some("1995-12-31 23:59:59.000002")
            )
            .as_deref(),
            Some("8807:59:59.999999")
        );
        assert_eq!(
            timediff_of(
                Some("1997-12-31 23:59:59.000001"),
                Some("1997-12-30 01:01:01.000002")
            )
            .as_deref(),
            Some("46:58:57.999999")
        );
        assert_eq!(
            timediff_of(
                Some("1997-12-30 23:59:59.000001"),
                Some("1997-12-31 23:59:59.000002")
            )
            .as_deref(),
            Some("-24:00:00.000001")
        );
        // datetime × 纯 time 混合 → NULL
        assert_eq!(
            timediff_of(Some("1997-12-31 23:59:59"), Some("23:59:59")),
            None
        );
    }

    #[test]
    fn makedate_basic() {
        assert_eq!(
            makedate_of(Some(1997), Some(1)).as_deref(),
            Some("1997-01-01")
        );
        // 两位年折算：03 → 2003（<70 → 20xx）
        assert_eq!(
            makedate_of(Some(3), Some(1)).as_deref(),
            Some("2003-01-01")
        );
        assert_eq!(
            makedate_of(Some(9999), Some(365)).as_deref(),
            Some("9999-12-31")
        );
        // 平年无 366 天 → NULL
        assert_eq!(makedate_of(Some(9999), Some(366)), None);
        assert_eq!(makedate_of(Some(1997), Some(0)), None);
    }

    #[test]
    fn maketime_basic() {
        assert_eq!(
            maketime_of(Some(10), Some(11), Some(12)).as_deref(),
            Some("10:11:12")
        );
        // 分/秒越界 → NULL
        assert_eq!(maketime_of(Some(10), Some(60), Some(12)), None);
        assert_eq!(maketime_of(Some(10), Some(11), Some(60)), None);
        // 超 838 上限 → NULL
        assert_eq!(maketime_of(Some(839), Some(0), Some(0)), None);
        // 负时合法（TIME 上限按绝对值口径）
        assert_eq!(
            maketime_of(Some(-10), Some(11), Some(12)).as_deref(),
            Some("-10:11:12")
        );
    }

    #[test]
    fn addsubtime_basic() {
        // datetime + 跨度（含天数前缀 "1 1:1:1.000002"）
        assert_eq!(
            addsubtime_of(
                Some("1997-12-31 23:59:59.999999"),
                Some("1 1:1:1.000002"),
                1
            )
            .as_deref(),
            Some("1998-01-02 01:01:01.000001")
        );
        // datetime 第二参数非合法时间跨度（datetime 形态）→ NULL（MySQL 语义，带 warning）
        assert_eq!(
            addsubtime_of(
                Some("1997-12-31 23:59:59.999999"),
                Some("1998-01-01 01:01:01.999999"),
                1
            ),
            None
        );
        // time − time → 时间差形态（可为负）：1:00:00.999999 − 2:00:00.999998 = −0:59:59.999999
        assert_eq!(
            addsubtime_of(Some("01:00:00.999999"), Some("02:00:00.999998"), -1)
                .as_deref(),
            Some("-00:59:59.999999")
        );
        assert_eq!(
            addsubtime_of(Some("02:01:01.999999"), Some("01:01:01.999999"), -1)
                .as_deref(),
            Some("01:00:00.000000")
        );
    }
}

// ══ plan62 F-02② 日期函数批量收编：值级断言（MySQL 手工锚定）══
// 锚点真值核对来源：2026-10-10 = Saturday（公历历算）；
// 1970-01-01 = Thursday（Unix 纪元历法常量）。
#[cfg(test)]
mod plan62_f02_date_batch {
    use crate::date_functions::*;

    #[test]
    fn dayname_and_weekday_anchored() {
        // '2026-10-10' = Saturday
        assert_eq!(dayname_of(Some("2026-10-10")).as_deref(), Some("Saturday"));
        assert_eq!(dayname_of(Some("1970-01-01")).as_deref(), Some("Thursday"));
        assert_eq!(dayname_of(Some("2026-10-11")).as_deref(), Some("Sunday"));
        // NULL 传播
        assert_eq!(dayname_of(None), None);
        // 纯时间串无日期部分 → NULL
        assert_eq!(dayname_of(Some("01:02:03")), None);
        // weekday: Mon=0 … Sun=6
        assert_eq!(weekday_of(Some("2026-10-10")), Some(5), "Saturday → 5");
        assert_eq!(weekday_of(Some("1970-01-01")), Some(3), "Thursday → 3");
    }

    #[test]
    fn dayofweek_and_dayofyear_quarter() {
        // ODBC 口径：Sun=1 … Sat=7
        assert_eq!(dayofweek_of(Some("2026-10-10")), Some(7), "Saturday → 7");
        assert_eq!(dayofweek_of(Some("2026-10-11")), Some(1), "Sunday → 1");
        assert_eq!(dayofweek_of(Some("1970-01-01")), Some(5), "Thursday → 5");
        // dayofyear
        assert_eq!(dayofyear_of(Some("2026-01-01")), Some(1));
        assert_eq!(dayofyear_of(Some("2026-10-10")), Some(283), "平年 10-10 = 31+28+31+30+31+30+31+31+30+10");
        assert_eq!(dayofyear_of(Some("2024-03-01")), Some(61), "闰年 1-31+2-29+1");
        // quarter
        assert_eq!(quarter_of(Some("2026-10-10")), Some(4));
        assert_eq!(quarter_of(Some("2026-01-15")), Some(1));
        assert_eq!(quarter_of(Some("2026-06-30")), Some(2));
    }

    /// BATCH-140 对拍缺口 #1 回归锚：month()（year/day 在而 month 漏注册——
    /// 差分对拍 corpus/my/diff_mysql_harness.sh 抓出；真 MySQL 8.0.46 对拍值）
    #[test]
    fn month_of_matches_mysql() {
        use crate::date_functions::mysql_family::mysql_date_family::month_of;
        assert_eq!(month_of(Some("2026-05-06")), Some(5));
        assert_eq!(month_of(Some("2026-01-01")), Some(1));
        assert_eq!(month_of(Some("2026-12-31")), Some(12));
        assert_eq!(month_of(Some("bad")), None, "非日期文本 → NULL");
        assert_eq!(month_of(None), None);
    }

    #[test]
    fn monthname_last_day_time_to_sec() {
        assert_eq!(monthname_of(Some("2026-10-10")).as_deref(), Some("October"));
        assert_eq!(monthname_of(Some("2026-01-01")).as_deref(), Some("January"));
        assert_eq!(monthname_of(Some("2026-13-01")), None, "月越界 → NULL");
        // last_day
        assert_eq!(last_day_of(Some("2026-02-10")).as_deref(), Some("2026-02-28"), "平年 2 月");
        assert_eq!(last_day_of(Some("2024-02-10")).as_deref(), Some("2024-02-29"), "闰年 2 月");
        assert_eq!(last_day_of(Some("2026-10-10")).as_deref(), Some("2026-10-31"));
        // time_to_sec
        assert_eq!(time_to_sec_of(Some("01:02:03")), Some(3723), "1*3600+2*60+3");
        assert_eq!(time_to_sec_of(Some("00:00:00")), Some(0));
    }

    #[test]
    fn period_add_anchored() {
        // PERIOD_ADD(202610, 3) = 202701
        assert_eq!(period_add_of(Some(202610), Some(3)), Some(202701));
        // 跨年回退：PERIOD_ADD(202601, -2) = 202511
        assert_eq!(period_add_of(Some(202601), Some(-2)), Some(202511));
        // 非法月 → NULL
        assert_eq!(period_add_of(Some(202613), Some(1)), None);
    }
}
