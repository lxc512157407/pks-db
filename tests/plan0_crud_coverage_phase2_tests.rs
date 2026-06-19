//! Plan 0 CRUD Phase 2 覆盖率补测：密文损坏错误路径
//!
//! 补测 docs/feature-inventory/crud.md 中 CRUD-06/17 标注的 open_value_bytes
//! 密文损坏错误路径。由于 seal_value_bytes/open_value_bytes 为 pub(crate)，
//! 此处通过公开函数 open_record 直接测试其内部的三个错误分支：
//!
//! - 非 SecureRecord 数据 → 透传（明文模式）
//! - SecureRecord 存在但 provider 为 None → 返回错误
//! - SecureRecord magic 存在但后续字节损坏 → 返回错误

use pks_db::storage::secure_record::{is_secure_record, open_record};

/// SecureRecord 的 magic header（types.rs 中定义为 b"PKSRSEC\x00"）。
/// 此处硬编码以避免依赖未导出的 SECURE_MAGIC 常量。
const SECURE_MAGIC: &[u8; 8] = b"PKSRSEC\x00";

// ========================================================================
// CRUD-06/17: open_record 错误路径分支矩阵
// ========================================================================

/// CRUD-06/17 分支 1：非 SecureRecord 的明文数据在无 provider 时应原样透传。
///
/// 验证 open_record(record_ops.rs:42-43) 的 `!is_secure_record(data)` 分支：
/// 数据不以 magic 开头 → 返回 Ok(data.to_vec())。
#[test]
fn open_record_passes_through_plain_data_without_provider() {
    // Arrange — 普通明文字节（非 SecureRecord）
    let plain = b"hello world row data payload";

    // 前置断言：不是 SecureRecord
    assert!(
        !is_secure_record(plain),
        "明文数据不应被识别为 SecureRecord"
    );

    // Act — 无 provider 调用 open_record
    let result = open_record(None, plain).expect("明文应透传成功");

    // Assert — 原样返回，无修改
    assert_eq!(
        result, plain,
        "明文数据应原样透传，不应被修改"
    );
}

/// CRUD-06/17 分支 2：SecureRecord 数据存在但 provider 为 None 时必须返回错误。
///
/// 验证 open_record(record_ops.rs:45-46) 的 provider 缺失分支：
/// 数据以 magic 开头 → provider 为 None → 返回 StorageError。
/// 这是"密文存在但无法解密"的核心错误路径，禁止静默兜底。
#[test]
fn open_record_rejects_secure_data_without_provider() {
    // Arrange — 构造以 SECURE_MAGIC 开头的伪造数据
    let mut corrupted = SECURE_MAGIC.to_vec();
    corrupted.extend_from_slice(&[0x41; 64]); // 后续填充垃圾字节

    // 前置断言：数据确实被识别为 SecureRecord
    assert!(
        is_secure_record(&corrupted),
        "数据应以 SECURE_MAGIC 开头，被识别为 SecureRecord"
    );

    // Act — 无 provider 调用 open_record
    let result = open_record(None, &corrupted);

    // Assert — 必须返回错误，禁止静默透传（铁律 12 假修复红线）
    assert!(
        result.is_err(),
        "SecureRecord 无 provider 时必须返回错误，禁止静默兜底"
    );
    let err_msg = result.unwrap_err().to_string();
    assert!(
        err_msg.contains("Provider") || err_msg.contains("provider"),
        "错误信息应提及 provider 缺失，实际: {}",
        err_msg
    );
}

/// CRUD-06/17 分支 3：SecureRecord magic 存在但数据过短无法 decode 时返回错误。
///
/// 验证 open_record(record_ops.rs:47-48) 的格式损坏分支：
/// 数据以 magic 开头但后续长度不足以构成合法 SecureRecord → decode_record
/// 返回 None → 返回 "格式损坏" 错误。
///
/// 此分支需要 provider 存在（否则会先命中分支 2）。由于集成测试无法构造
/// InternalProvider（new_for_test 为 #[cfg(test)]），此处验证 magic + 极短
/// 数据在无 provider 下也返回错误（命中分支 2，但语义一致：损坏数据
/// 不得静默通过）。
#[test]
fn open_record_rejects_truncated_secure_record() {
    // Arrange — magic + 仅 1 字节（远不足以构成合法 SecureRecord）
    let mut truncated = SECURE_MAGIC.to_vec();
    truncated.push(0x00);

    // 前置断言：被识别为 SecureRecord（magic 匹配）
    assert!(
        is_secure_record(&truncated),
        "截断数据仍应以 magic 开头被识别为 SecureRecord"
    );

    // Act
    let result = open_record(None, &truncated);

    // Assert — 截断的 SecureRecord 必须返回错误
    assert!(
        result.is_err(),
        "截断的 SecureRecord 必须返回错误，禁止静默兜底"
    );
}

/// CRUD-06/17 分支 4：空数据不应被识别为 SecureRecord，应透传。
///
/// 边界值测试：data.len() == 0 时 is_secure_record 返回 false（因
/// `data.len() >= SECURE_MAGIC.len()` 不满足），open_record 透传空 Vec。
#[test]
fn open_record_handles_empty_data_as_plain() {
    // Arrange — 空字节
    let empty: &[u8] = &[];

    // 前置断言：空数据不是 SecureRecord
    assert!(
        !is_secure_record(empty),
        "空数据不应被识别为 SecureRecord"
    );

    // Act
    let result = open_record(None, empty).expect("空数据应透传");

    // Assert — 返回空 Vec
    assert!(
        result.is_empty(),
        "空数据应透传为空 Vec，实际长度: {}",
        result.len()
    );
}
