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
