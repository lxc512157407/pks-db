//! PKCS7 填充
//!
//! 对称加密分组填充的标准实现，用于 SM4 等块密码。

/// PKCS7 填充
///
/// 将数据填充到 block_size 的整数倍，填充值为填充字节数。
pub(crate) fn pkcs7_pad(data: &[u8], block_size: usize) -> Vec<u8> {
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
pub(crate) fn pkcs7_unpad(data: &mut Vec<u8>) -> Option<Vec<u8>> {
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
