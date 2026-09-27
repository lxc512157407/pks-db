//! mask_error_tests（自 context.rs 内联块外置，内容 1:1）。

#[cfg(all(test, feature = "datafusion-integration"))]
use super::external::mask_error;

/// 标准 scheme://user:password@host 形态：密码段替换 ***。
#[test]
fn masks_password_in_conn_str() {
    let msg = "PostgreSQL connection failed: postgres://admin:s3cret@db.host:5432/erp";
    let masked = mask_error(msg);
    assert!(
        !masked.contains("s3cret"),
        "明文密码不得外泄: {masked}"
    );
    assert!(masked.contains("admin:***@"), "密码段替换为 ***: {masked}");
}

/// 无连接串消息原样透传（不含 :// 时零处理）。
#[test]
fn plain_message_passthrough() {
    assert_eq!(mask_error("io error: disk full"), "io error: disk full");
}

/// 连接串无密码（user@host）：冒号不存在，不替换不 panic。
#[test]
fn no_password_unchanged() {
    let msg = "failed: mysql://root@10.0.0.1:3306/logs";
    assert_eq!(mask_error(msg), msg, "无 user:pass 段保持原样");
}

/// 非 ASCII 密码同样脱敏（字节区间替换，UTF-8 安全）。
#[test]
fn non_ascii_password_masked() {
    let msg = "err: postgres://u:密码明文@h/db";
    let masked = mask_error(msg);
    assert!(!masked.contains("密码明文"), "非 ASCII 密码同样脱敏");
}
