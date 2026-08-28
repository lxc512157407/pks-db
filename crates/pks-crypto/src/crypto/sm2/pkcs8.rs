//! SM2 PKCS#8 私钥 DER 编解码（Plan 15 S15.2）
//!
//! 基于 RFC 5915（ECPrivateKey）+ RFC 5208（PrivateKeyInfo）。
//! DER 编码手工构造（SM2 密钥格式固定，无需通用 DER 库），
//! PEM 包装使用 `pem` crate。feature gate `sm2-pki` 控制编译。
//!
//! ## 输出格式
//!
//! ```text
//! -----BEGIN PRIVATE KEY-----
//! <base64 of DER-encoded PrivateKeyInfo>
//! -----END PRIVATE KEY-----
//! ```
//!
//! 与 gmssl / openssl 兼容。

use super::der_util::{
    SM2_OID_DER, der_context_constructed, der_field_content, der_sequence_content, der_tag_length,
    encode_bit_string, parse_algorithm_identifier, skip_der_field,
};
use crate::crypto::sm2::key::Sm2KeyPair;
use crate::error::{PksError, PksResult};

const PEM_LABEL: &str = "PRIVATE KEY";

/// 将 SM2 密钥对导出为 PKCS#8 PEM 字符串
pub fn export_pkcs8_pem(kp: &Sm2KeyPair) -> PksResult<String> {
    let der = encode_ec_private_key(kp)?;
    let wrapped = wrap_private_key_info(&der)?;
    Ok(pem::encode(&pem::Pem::new(PEM_LABEL, wrapped)))
}

/// 从 PKCS#8 PEM 字符串导入 SM2 密钥对
pub fn import_pkcs8_pem(pem_str: &str) -> PksResult<Sm2KeyPair> {
    let pem_data = pem::parse(pem_str)
        .map_err(|e| PksError::ValidationError(format!("PEM parse failed: {}", e)))?;
    if pem_data.tag() != PEM_LABEL {
        return Err(PksError::ValidationError(format!(
            "期望 PEM 标签 '{}'，实际 '{}'",
            PEM_LABEL,
            pem_data.tag()
        )));
    }
    let priv_bytes = decode_private_key_info(pem_data.contents())?;
    Sm2KeyPair::from_private_key(&priv_bytes)
}

// ---------------------------------------------------------------------------
// ECPrivateKey 编解码（RFC 5915）
// ---------------------------------------------------------------------------

/// 将 SM2 密钥对编码为 ECPrivateKey DER 字节（RFC 5915）
///
/// ECPrivateKey SEQUENCE:
///   INTEGER 1           (version)
///   OCTET STRING (32)   (privateKey)
///   [0] EXPLICIT OID    (parameters: SM2 OID)
///   [1] EXPLICIT BIT STRING (publicKey: 04||x||y, 520 bits)
fn encode_ec_private_key(kp: &Sm2KeyPair) -> PksResult<Vec<u8>> {
    let priv_bytes = kp.export_private_key(); // 32 bytes

    let version = der_tag_length(0x02, &[0x01]); // INTEGER 1
    let priv_octet = der_tag_length(0x04, &priv_bytes[..]); // OCTET STRING
    let params = der_context_constructed(0, SM2_OID_DER); // [0] EXPLICIT OID

    let pub_bytes = kp.export_public_key(); // 65 bytes: 04||x||y
    let pub_bitstring = encode_bit_string(&pub_bytes); // BIT STRING
    let pub_field = der_context_constructed(1, &pub_bitstring); // [1] EXPLICIT

    let mut body = Vec::new();
    body.extend_from_slice(&version);
    body.extend_from_slice(&priv_octet);
    body.extend_from_slice(&params);
    body.extend_from_slice(&pub_field);

    Ok(der_tag_length(0x30, &body))
}

// ---------------------------------------------------------------------------
// PrivateKeyInfo 包装（RFC 5208）
// ---------------------------------------------------------------------------

/// 用 PrivateKeyInfo 包装 ECPrivateKey（RFC 5208）
///
/// PrivateKeyInfo ::= SEQUENCE {
///     version INTEGER (0),
///     algorithm AlgorithmIdentifier,    -- SEQUENCE { OID, NULL }
///     privateKey OCTET STRING            -- 内嵌 ECPrivateKey DER
/// }
fn wrap_private_key_info(ec_der: &[u8]) -> PksResult<Vec<u8>> {
    let version = der_tag_length(0x02, &[0x00]);

    // AlgorithmIdentifier: SEQUENCE { OID, NULL }
    let algo_content = [SM2_OID_DER, &der_tag_length(0x05, &[])].concat();
    let algo_seq = der_tag_length(0x30, &algo_content);

    // privateKey: OCTET STRING wrapping ECPrivateKey DER
    let wrapped_key = der_tag_length(0x04, ec_der);

    let mut body = Vec::new();
    body.extend_from_slice(&version);
    body.extend_from_slice(&algo_seq);
    body.extend_from_slice(&wrapped_key);

    Ok(der_tag_length(0x30, &body))
}

/// 从 PrivateKeyInfo DER 解码 SM2 私钥
fn decode_private_key_info(der: &[u8]) -> PksResult<Vec<u8>> {
    // PrivateKeyInfo SEQUENCE
    let pki_inner = der_sequence_content(der)
        .ok_or_else(|| PksError::ValidationError("PKCS#8: cannot parse SEQUENCE header".into()))?;

    // 跳过 version (INTEGER, 3 bytes)
    let pos = skip_der_field(pki_inner, 0)
        .ok_or_else(|| PksError::ValidationError("PKCS#8: version field parse failed".into()))?;

    // 🟠-1 + 🔴-3 修复（09-crypto 审计）：解析 AlgorithmIdentifier 并验证：
    //   1. OID == SM2_OID_DER（🟠-1：防止 RSA/P256/Ed25519 密钥混淆）
    //   2. parameters 字段为 NULL 或缺省（🔴-3：防止 OID 正确但 parameters 指向其他曲线
    //      的跨曲线混淆——如 NamedCurve OID 指向 P-256 而私钥被当 SM2 标量解析）
    // 两项校验均在共享 helper `parse_algorithm_identifier` 中完成。
    // 原代码用 `skip_der_field` 直接跳过 AlgorithmIdentifier，OID 和 parameters 均未验证。
    let (algo_end, oid_tlv) = parse_algorithm_identifier(pki_inner, pos)
        .ok_or_else(|| PksError::ValidationError("PKCS#8: AlgorithmIdentifier parse failed".into()))?;
    if oid_tlv != SM2_OID_DER {
        return Err(PksError::ValidationError(format!(
            "PKCS#8: 算法 OID 不匹配（期望 SM2 1.2.156.10197.1.301，实际 {:02X?}）",
            oid_tlv
        )));
    }

    // privateKey OCTET STRING → ECPrivateKey DER 字节
    let octet_content = der_field_content(pki_inner, algo_end, 0x04).ok_or_else(|| {
        PksError::ValidationError("PKCS#8: privateKey OCTET STRING parse failed".into())
    })?;

    // 解析 ECPrivateKey: SEQUENCE { INTEGER(1), OCTET STRING(32), ... }
    let ec_inner = der_sequence_content(octet_content).ok_or_else(|| {
        PksError::ValidationError("PKCS#8: ECPrivateKey SEQUENCE parse failed".into())
    })?;

    // 跳过 version INTEGER
    let pos = skip_der_field(ec_inner, 0)
        .ok_or_else(|| PksError::ValidationError("ECPrivateKey: version parse failed".into()))?;

    // 提取 privateKey OCTET STRING
    let priv_raw = der_field_content(ec_inner, pos, 0x04).ok_or_else(|| {
        PksError::ValidationError("ECPrivateKey: privateKey OCTET STRING parse failed".into())
    })?;

    if priv_raw.len() != 32 {
        return Err(PksError::ValidationError(format!(
            "SM2 私钥必须 32 字节，实际 {}",
            priv_raw.len()
        )));
    }

    Ok(priv_raw.to_vec())
}
