//! PKCS7 填充
//!
//! 对称加密分组填充的标准实现，用于 SM4 等块密码。

// 密码学核心模块：数组/切片边界恒定，文件级豁免
#![allow(clippy::indexing_slicing)]
/// PKCS7 填充
///
/// 将数据填充到 block_size 的整数倍，填充值为填充字节数。
/// PKCS7 填充。
///
/// 暴露为 pub 以供 tests/ 集成测试直接验证边界行为。
#[doc(hidden)]
pub fn pkcs7_pad(data: &[u8], block_size: usize) -> Vec<u8> {
    // BugHunt-18 FIX (BUG-18-2 / BUG-18-3)：
    // 1) block_size=0 时 `data.len() % block_size` 触发裸除零 panic（消息晦涩）；
    // 2) block_size>255 时 `pad_len as u8` 静默截断，填充字节值错误且数据不可恢复。
    // PKCS7 规范要求 1 <= pad_len <= block_size <= 255（pad_len 占单字节），
    // 非法 block_size 属编程错误，应明确报错而非静默损坏。
    assert!(
        block_size > 0 && block_size <= 255,
        "PKCS7 block_size 必须在 1..=255 范围内，实际为 {block_size}"
    );
    let pad_len = block_size - (data.len() % block_size);
    let mut result = Vec::with_capacity(data.len() + pad_len);
    result.extend_from_slice(data);
    result.resize(data.len() + pad_len, pad_len as u8);
    result
}

/// PKCS7 去填充
///
/// 校验并移除 PKCS7 填充，返回去除填充后的数据。
/// 填充格式错误时返回 None。
/// PKCS7 去填充。
///
/// 暴露为 pub 以供 tests/ 集成测试直接验证边界行为。
#[doc(hidden)]
pub fn pkcs7_unpad(data: &mut Vec<u8>) -> Option<Vec<u8>> {
    if data.is_empty() {
        return None;
    }
    let pad_len = *data.last()? as usize;
    if pad_len == 0 || pad_len > data.len() {
        return None;
    }
    // 校验所有填充字节值一致
    for &byte in &data[data.len() - pad_len..] {
        if byte as usize != pad_len {
            return None;
        }
    }
    data.truncate(data.len() - pad_len);
    Some(std::mem::take(data))
}
