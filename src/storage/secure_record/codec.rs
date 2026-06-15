//! SecureRecord 二进制编解码
//!
//! v2 格式：magic/version/enc_alg/sig_alg/provider_len/cipher_len/hash/sig_len/wrap_len/user_len/provider/cipher/sig/wrap/user。

use super::types::{
    EncryptedBlob, SecureRecord, SECURE_MAGIC, SECURE_VERSION, V1_HEADER_LEN, V2_HEADER_LEN,
};

/// 判断字节是否为 SecureRecord。
pub fn is_secure_record(data: &[u8]) -> bool {
    data.len() >= SECURE_MAGIC.len() && &data[..SECURE_MAGIC.len()] == SECURE_MAGIC
}

/// 编码 SecureRecord。
pub fn encode_record(record: &SecureRecord) -> Vec<u8> {
    let provider = record.provider_id.as_bytes();
    let cipher = &record.encrypted.ciphertext;
    let sig = &record.signature;
    let wrap = &record.wrapped_dek;
    let user = &record.sm9_user_id;
    let mut out = Vec::with_capacity(
        V2_HEADER_LEN + provider.len() + cipher.len() + sig.len() + wrap.len() + user.len(),
    );
    write_header(&mut out, record, provider.len(), cipher.len(), sig.len());
    out.extend_from_slice(&(wrap.len() as u32).to_le_bytes());
    out.extend_from_slice(&(user.len() as u16).to_le_bytes());
    out.extend_from_slice(provider);
    out.extend_from_slice(cipher);
    out.extend_from_slice(sig);
    out.extend_from_slice(wrap);
    out.extend_from_slice(user);
    out
}

/// 解码 SecureRecord，兼容 v1 无 SM9 字段格式。
pub fn decode_record(data: &[u8]) -> Option<SecureRecord> {
    if !is_secure_record(data) || data.len() < V1_HEADER_LEN {
        return None;
    }
    match data[4] {
        1 => decode_v1(data),
        SECURE_VERSION => decode_v2(data),
        _ => None,
    }
}

fn write_header(
    out: &mut Vec<u8>,
    record: &SecureRecord,
    p_len: usize,
    c_len: usize,
    s_len: usize,
) {
    out.extend_from_slice(SECURE_MAGIC);
    out.push(SECURE_VERSION);
    out.push(record.encrypted.alg);
    out.push(record.signature_alg);
    out.extend_from_slice(&(p_len as u16).to_le_bytes());
    out.extend_from_slice(&(c_len as u32).to_le_bytes());
    out.extend_from_slice(&record.sm3_hash);
    out.extend_from_slice(&(s_len as u32).to_le_bytes());
}

fn decode_v1(data: &[u8]) -> Option<SecureRecord> {
    let (provider_len, cipher_len, hash, sig_len) = read_v1_lengths(data)?;
    split_record(data, V1_HEADER_LEN, provider_len, cipher_len, sig_len, 0, 0).map(|mut r| {
        r.sm3_hash = hash;
        r
    })
}

fn decode_v2(data: &[u8]) -> Option<SecureRecord> {
    if data.len() < V2_HEADER_LEN {
        return None;
    }
    let (provider_len, cipher_len, hash, sig_len) = read_v1_lengths(data)?;
    let wrap_len = u32::from_le_bytes(data[49..53].try_into().ok()?) as usize;
    let user_len = u16::from_le_bytes(data[53..55].try_into().ok()?) as usize;
    split_record(
        data,
        V2_HEADER_LEN,
        provider_len,
        cipher_len,
        sig_len,
        wrap_len,
        user_len,
    )
    .map(|mut r| {
        r.sm3_hash = hash;
        r
    })
}

fn read_v1_lengths(data: &[u8]) -> Option<(usize, usize, [u8; 32], usize)> {
    let provider_len = u16::from_le_bytes(data[7..9].try_into().ok()?) as usize;
    let cipher_len = u32::from_le_bytes(data[9..13].try_into().ok()?) as usize;
    let mut hash = [0u8; 32];
    hash.copy_from_slice(&data[13..45]);
    let sig_len = u32::from_le_bytes(data[45..49].try_into().ok()?) as usize;
    Some((provider_len, cipher_len, hash, sig_len))
}

fn split_record(
    data: &[u8],
    start: usize,
    provider_len: usize,
    cipher_len: usize,
    sig_len: usize,
    wrap_len: usize,
    user_len: usize,
) -> Option<SecureRecord> {
    let cipher_start = start.checked_add(provider_len)?;
    let sig_start = cipher_start.checked_add(cipher_len)?;
    let wrap_start = sig_start.checked_add(sig_len)?;
    let user_start = wrap_start.checked_add(wrap_len)?;
    let end = user_start.checked_add(user_len)?;
    if data.len() != end {
        return None;
    }
    Some(SecureRecord {
        provider_id: String::from_utf8(data[start..cipher_start].to_vec()).ok()?,
        encrypted: EncryptedBlob {
            alg: data[5],
            ciphertext: data[cipher_start..sig_start].to_vec(),
        },
        sm3_hash: [0u8; 32],
        signature_alg: data[6],
        signature: data[sig_start..wrap_start].to_vec(),
        wrapped_dek: data[wrap_start..user_start].to_vec(),
        sm9_user_id: data[user_start..end].to_vec(),
    })
}
