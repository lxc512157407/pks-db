use super::*;

#[test]
fn iso_to_days_valid() {
    // epoch 日
    assert_eq!(iso_to_days("1970-01-01"), Some(0));
    assert_eq!(iso_to_days("1971-01-01"), Some(365));
    assert_eq!(iso_to_days("2000-03-01"), Some(11017));
}

#[test]
fn iso_to_days_invalid_forms() {
    assert_eq!(iso_to_days(""), None);
    assert_eq!(iso_to_days("not-a-date"), None);
    assert_eq!(iso_to_days("1970-13-01"), None, "月越界");
    assert_eq!(iso_to_days("1970-00-10"), None, "月零");
    assert_eq!(iso_to_days("1970-01-32"), None, "日越界");
}

/// BATCH-104 §一 B 面：Date32 日序数 → ISO 串必须与 iso_to_days 互逆
/// （DF 常量折叠产后 DSQP 过滤值槽回写存储侧 ISO 形态的转换基础）。
#[test]
fn days_to_iso_roundtrips_and_anchors() {
    assert_eq!(days_to_iso(0), "1970-01-01");
    assert_eq!(days_to_iso(365), "1971-01-01");
    assert_eq!(days_to_iso(11017), "2000-03-01");
    // 负日序（1970 前）与语料实测值
    assert_eq!(days_to_iso(-1), "1969-12-31");
    assert_eq!(days_to_iso(-4650), "1957-04-09");
    for d in [-4650, -1, 0, 1, 365, 11017, 25567] {
        assert_eq!(iso_to_days(&days_to_iso(d)), Some(d), "roundtrip days={d}");
    }
}
