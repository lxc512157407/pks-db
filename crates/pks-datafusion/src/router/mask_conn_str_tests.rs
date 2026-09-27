//! mask_conn_str_tests（自 router.rs 内联块外置，内容 1:1）。

#![cfg(test)]
use super::mask_conn_str;

#[test]
fn masks_password_in_pg_conn_str() {
    let masked = mask_conn_str("postgres://admin:secret@db.host:5432/erp");
    assert_eq!(masked, "postgres://admin:***@db.host:5432/erp");
}

#[test]
fn masks_password_in_mysql_conn_str() {
    let masked = mask_conn_str("mysql://root:pass123@10.0.0.1:3306/logs");
    assert_eq!(masked, "mysql://root:***@10.0.0.1:3306/logs");
}

#[test]
fn no_password_unchanged() {
    let masked = mask_conn_str("postgres://admin@db.host:5432/erp");
    assert_eq!(masked, "postgres://admin@db.host:5432/erp");
}

#[test]
fn non_url_passthrough() {
    let path = "/data/orders.csv";
    assert_eq!(mask_conn_str(path), path);
}
