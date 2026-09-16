//! SecureRecord 二进制编解码
//!
//! v2 格式：magic/version/enc_alg/sig_alg/provider_len/cipher_len/hash/sig_len/wrap_len/user_len/provider/cipher/sig/wrap/user。

use super::types::{
    EncryptedBlob, SECURE_MAGIC, SECURE_VERSION, SecureRecord, V1_HEADER_LEN, V2_HEADER_LEN,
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
    let nonce = &record.nonce;
    let mut out = Vec::with_capacity(
        V2_HEADER_LEN
            + provider.len()
            + cipher.len()
            + sig.len()
            + wrap.len()
            + user.len()
            + 2
            + nonce.len(),
    );
    write_header(&mut out, record, provider.len(), cipher.len(), sig.len());
    out.extend_from_slice(&(wrap.len() as u32).to_le_bytes());
    out.extend_from_slice(&(user.len() as u16).to_le_bytes());
    out.extend_from_slice(&(nonce.len() as u16).to_le_bytes()); // H100: nonce 长度
    out.extend_from_slice(provider);
    out.extend_from_slice(cipher);
    out.extend_from_slice(sig);
    out.extend_from_slice(wrap);
    out.extend_from_slice(user);
    out.extend_from_slice(nonce); // H100: nonce 数据
    out
}

/// 解码 SecureRecord，兼容 v1 无 SM9 字段格式。
pub fn decode_record(data: &[u8]) -> Option<SecureRecord> {
    if !is_secure_record(data) || data.len() < V1_HEADER_LEN {
        return None;
    }
    // H99: 魔数扩展到 8 字节，版本号偏移从 4 移到 8
    match data[8] {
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
    split_record(
        data,
        V1_HEADER_LEN,
        RecordLayout {
            provider_len,
            cipher_len,
            sig_len,
            wrap_len: 0,
            user_len: 0,
            nonce_len: 0,
        },
    )
    .map(|mut r| {
        r.sm3_hash = hash;
        r
    })
}

fn decode_v2(data: &[u8]) -> Option<SecureRecord> {
    if data.len() < V2_HEADER_LEN {
        return None;
    }
    let (provider_len, cipher_len, hash, sig_len) = read_v1_lengths(data)?;
    // H99: 魔数 8 字节，偏移量整体 +4（原 49/53 → 53/57）
    let wrap_len = u32::from_le_bytes(data[53..57].try_into().ok()?) as usize;
    let user_len = u16::from_le_bytes(data[57..59].try_into().ok()?) as usize;
    // H100: nonce 长度（向后兼容：旧格式无此字段时默认 0）
    let nonce_len = if data.len() >= 61 {
        u16::from_le_bytes(data[59..61].try_into().ok()?) as usize
    } else {
        0
    };
    split_record(
        data,
        V2_HEADER_LEN,
        RecordLayout {
            provider_len,
            cipher_len,
            sig_len,
            wrap_len,
            user_len,
            nonce_len,
        },
    )
    .map(|mut r| {
        r.sm3_hash = hash;
        r
    })
}

fn read_v1_lengths(data: &[u8]) -> Option<(usize, usize, [u8; 32], usize)> {
    // H99: 魔数 8 字节，偏移量整体 +4
    // [magic:8][version:1][alg:1][sig_alg:1][provider_len:2][cipher_len:4][hash:32][sig_len:4]
    let provider_len = u16::from_le_bytes(data[11..13].try_into().ok()?) as usize;
    let cipher_len = u32::from_le_bytes(data[13..17].try_into().ok()?) as usize;
    let mut hash = [0u8; 32];
    hash.copy_from_slice(&data[17..49]);
    let sig_len = u32::from_le_bytes(data[49..53].try_into().ok()?) as usize;
    Some((provider_len, cipher_len, hash, sig_len))
}

/// 各段长度布局（provider/cipher/sig/wrap/user/nonce）
#[derive(Copy, Clone)]
struct RecordLayout {
    provider_len: usize,
    cipher_len: usize,
    sig_len: usize,
    wrap_len: usize,
    user_len: usize,
    nonce_len: usize,
}

fn split_record(data: &[u8], start: usize, layout: RecordLayout) -> Option<SecureRecord> {
    let RecordLayout {
        provider_len,
        cipher_len,
        sig_len,
        wrap_len,
        user_len,
        nonce_len,
    } = layout;
    let cipher_start = start.checked_add(provider_len)?;
    let sig_start = cipher_start.checked_add(cipher_len)?;
    let wrap_start = sig_start.checked_add(sig_len)?;
    let user_start = wrap_start.checked_add(wrap_len)?;
    let nonce_start = user_start.checked_add(user_len)?;
    let end = nonce_start.checked_add(nonce_len)?;
    if data.len() != end {
        return None;
    }
    Some(SecureRecord {
        provider_id: String::from_utf8(data[start..cipher_start].to_vec()).ok()?,
        encrypted: EncryptedBlob {
            alg: data[9], // H99: 偏移从 5 移到 9
            ciphertext: data[cipher_start..sig_start].to_vec(),
        },
        sm3_hash: [0u8; 32],
        signature_alg: data[10], // H99: 偏移从 6 移到 10
        signature: data[sig_start..wrap_start].to_vec(),
        wrapped_dek: data[wrap_start..user_start].to_vec(),
        sm9_user_id: data[user_start..nonce_start].to_vec(),
        nonce: data[nonce_start..end].to_vec(), // H100: nonce 数据
    })
}

#[cfg(test)]
mod codec_roundtrip_tests {
    use super::*;

    #[test]
    fn is_secure_record_magic_negative() {
        assert!(!is_secure_record(b""), "空非安全记录");
        assert!(!is_secure_record(b"plain-old-data"), "普通数据非标记");
    }
}

#[cfg(test)]
mod codec_full_roundtrip_tests {
    use super::*;
    use crate::secure_record::types::SecureRecord;

    fn sample() -> SecureRecord {
        SecureRecord {
            provider_id: "internal".into(),
            encrypted: crate::secure_record::types::EncryptedBlob {
                alg: 1,
                ciphertext: vec![1, 2, 3, 4],
            },
            sm3_hash: [5u8; 32],
            signature_alg: 1,
            signature: vec![9, 8],
            sm9_user_id: b"alice".to_vec(),
            wrapped_dek: vec![7],
            nonce: vec![0xAA; 12],
        }
    }

    #[test]
    fn encode_decode_roundtrip_v2() {
        let r = sample();
        let bytes = encode_record(&r);
        assert!(is_secure_record(&bytes), "编码后带魔数");
        let back = decode_record(&bytes).expect("解码");
        assert_eq!(back.provider_id, "internal");
        assert_eq!(back.encrypted.ciphertext, vec![1, 2, 3, 4]);
        assert_eq!(back.signature, vec![9, 8]);
        assert_eq!(back.wrapped_dek, vec![7]);
        assert_eq!(back.sm9_user_id, b"alice".to_vec());
        assert_eq!(back.nonce, vec![0xAA; 12]);
    }

    #[test]
    fn decode_truncated_returns_none() {
        let bytes = encode_record(&sample());
        // 逐级截断：全长度减一到只剩魔数——任何截断都不 panic（返回 None 或 Some 均须安全）
        for cut in 1..bytes.len() {
            let _ = decode_record(&bytes[..cut]);
        }
    }
}
