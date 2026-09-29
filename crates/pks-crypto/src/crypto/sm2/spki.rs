//! SM2 SPKI 公钥 DER 编解码（Plan 15 S15.2）
//!
//! 基于 RFC 5480（SubjectPublicKeyInfo）。
//! DER 编码手工构造（SM2 密钥格式固定，无需通用 DER 库），
//! PEM 包装使用 `pem` crate。feature gate `sm2-pki` 控制编译。
//!
//! ## 格式
//!
//! ```text
//! SubjectPublicKeyInfo ::= SEQUENCE {
//!     algorithm            AlgorithmIdentifier,
//!     subjectPublicKey     BIT STRING  -- 65 字节非压缩公钥 (04 || x || y)
//! }
//! ```
//!
//! 对外输出为 PEM（`-----BEGIN PUBLIC KEY-----`）。

use super::der_util::{
    SM2_OID_DER, decode_der_length, der_sequence_content, der_tag_length, encode_bit_string,
    parse_algorithm_identifier,
};
use crate::crypto::sm2::key::Sm2KeyPair;
use crate::error::{PksError, PksResult};

/// SPKI PEM 标签
const SPKI_PEM_LABEL: &str = "PUBLIC KEY";

/// 将 SM2 密钥对导出为 SPKI PEM 字符串（仅公钥）
pub fn export_spki_pem(kp: &Sm2KeyPair) -> PksResult<String> {
    let der = encode_spki_der(kp)?;
    Ok(pem::encode(&pem::Pem::new(SPKI_PEM_LABEL, der)))
}

/// 从 SPKI PEM 字符串导入 SM2 公钥（不包含私钥）
///
/// 返回的 `Sm2KeyPair` 不含私钥。
pub fn import_spki_pem(pem_str: &str) -> PksResult<Sm2KeyPair> {
    let pem_data = pem::parse(pem_str)
        .map_err(|e| PksError::ValidationError(format!("PEM parse failed: {}", e)))?;
    if pem_data.tag() != SPKI_PEM_LABEL {
        return Err(PksError::ValidationError(pks_common::i18n::msg(
            "expected PEM label '{0}', got '{1}'",
            &[SPKI_PEM_LABEL, pem_data.tag()],
        )));
    }
    decode_spki_der(pem_data.contents())
}

// ---------------------------------------------------------------------------
// SPKI DER 编解码（手工构造）
// ---------------------------------------------------------------------------

/// 将 SM2 公钥编码为 SPKI DER 字节
///
/// SubjectPublicKeyInfo SEQUENCE:
///   AlgorithmIdentifier SEQUENCE:
///     OID (SM2 OID)
///     NULL
///   BIT STRING (65 bytes: 04||x||y)
fn encode_spki_der(kp: &Sm2KeyPair) -> PksResult<Vec<u8>> {
    // AlgorithmIdentifier: SEQUENCE { OID, NULL }
    let algo_content = [SM2_OID_DER, &der_tag_length(0x05, &[])].concat();
    let algo_seq = der_tag_length(0x30, &algo_content);

    // subjectPublicKey: BIT STRING (65 bytes + unused bits byte)
    let pub_bytes = kp.export_public_key();
    let pub_bitstring = encode_bit_string(&pub_bytes);

    // 包装为 SEQUENCE
    let mut body = Vec::new();
    body.extend_from_slice(&algo_seq);
    body.extend_from_slice(&pub_bitstring);

    Ok(der_tag_length(0x30, &body))
}

/// 从 SPKI DER 解码 SM2 公钥
fn decode_spki_der(der: &[u8]) -> PksResult<Sm2KeyPair> {
    // SubjectPublicKeyInfo SEQUENCE
    let spki_inner = der_sequence_content(der)
        .ok_or_else(|| PksError::ValidationError("SPKI: cannot parse SEQUENCE header".into()))?;

    // 🟠-1 + 🔴-3 修复（09-crypto 审计）：解析 AlgorithmIdentifier 并验证：
    //   1. OID == SM2_OID_DER（🟠-1：防止 RSA/P256/Ed25519 公钥混淆）
    //   2. parameters 字段为 NULL 或缺省（🔴-3：防止跨曲线参数注入）
    // 两项校验均在共享 helper `parse_algorithm_identifier` 中完成。
    let (algo_end, oid_tlv) = parse_algorithm_identifier(spki_inner, 0)
        .ok_or_else(|| PksError::ValidationError("SPKI: AlgorithmIdentifier parse failed".into()))?;
    if oid_tlv != SM2_OID_DER {
        return Err(PksError::ValidationError(pks_common::i18n::msg(
            "SPKI: algorithm OID mismatch (expected SM2 1.2.156.10197.1.301, got {0:02X?})",
            &[format!("{:02X?}", oid_tlv)],
        )));
    }

    // 提取 BIT STRING：跳过 tag(0x03) + length + unused_bits(0x00)
    if algo_end + 3 >= spki_inner.len() || spki_inner[algo_end] != 0x03 {
        return Err(PksError::ValidationError(
            pks_common::i18n::msg("SPKI: BIT STRING tag missing", &[]),
        ));
    }
    let (bitstring_len, len_bytes) = decode_der_length(&spki_inner[algo_end + 1..])
        .ok_or_else(|| PksError::ValidationError("SPKI: BIT STRING length parse failed".into()))?;
    // BIT STRING: unused_bits(1) + data
    if bitstring_len < 1 {
        return Err(PksError::ValidationError(
            pks_common::i18n::msg("SPKI: BIT STRING data empty", &[]),
        ));
    }
    let data_start = algo_end + 1 + len_bytes + 1; // 跳过 tag + length + unused_bits
    let data_len = bitstring_len - 1; // 去掉 unused bits 字节
    let data_end = data_start + data_len;
    if data_end > spki_inner.len() {
        return Err(PksError::ValidationError(
            pks_common::i18n::msg("SPKI: BIT STRING data out of bounds", &[]),
        ));
    }
    let pub_data = &spki_inner[data_start..data_end];

    // 期望 65 字节非压缩格式 (04 || x || y)
    if pub_data.len() != 65 || pub_data[0] != 0x04 {
        return Err(PksError::ValidationError(pks_common::i18n::msg(
            "SM2 SPKI public key must be 65-byte uncompressed (first byte 0x04), got {0} bytes, first byte 0x{1:02x}",
            &[&pub_data.len().to_string(), &format!("0x{:02x}", pub_data[0])],
        )));
    }

    Sm2KeyPair::from_public_key_bytes(pub_data)
}
