//! conn_str_tests（自 context.rs 内联块外置，内容 1:1）。

#[cfg(all(test, feature = "datafusion-integration"))]
use super::parse_conn_str_params;
use secrecy::ExposeSecret;

#[test]
fn parses_full_conn_str() {
    let p = parse_conn_str_params("postgres://admin:secret@db.example.com:5432/erp");
    assert_eq!(p.get("user").unwrap().expose_secret(), "admin");
    assert_eq!(p.get("pass").unwrap().expose_secret(), "secret");
    assert_eq!(p.get("host").unwrap().expose_secret(), "db.example.com");
    assert_eq!(p.get("port").unwrap().expose_secret(), "5432");
    assert_eq!(p.get("db").unwrap().expose_secret(), "erp");
}

#[test]
fn parses_conn_str_without_password() {
    let p = parse_conn_str_params("mysql://root@10.5.0.1:3306/logs");
    assert_eq!(p.get("user").unwrap().expose_secret(), "root");
    assert!(p.get("pass").is_none());
    assert_eq!(p.get("host").unwrap().expose_secret(), "10.5.0.1");
    assert_eq!(p.get("tcp_port").unwrap().expose_secret(), "3306");
    assert_eq!(p.get("db").unwrap().expose_secret(), "logs");
}

#[test]
fn parses_conn_str_without_userinfo() {
    let p = parse_conn_str_params("postgres://db.host/dbname");
    assert!(p.get("user").is_none());
    assert_eq!(p.get("host").unwrap().expose_secret(), "db.host");
    assert_eq!(p.get("db").unwrap().expose_secret(), "dbname");
}
