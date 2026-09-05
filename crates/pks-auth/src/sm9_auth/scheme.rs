//! SM9 scheme 解析与凭证构造——Authorization 头识别/解析 + build_sm9_credential。

use pks_common::error::{PksError, PksResult};

use pks_crypto::crypto::sm9::Sm9Signature;

use super::{canonical_request, hex_decode};

/// 判断 Authorization 头是否为 SM9 scheme（大小写不敏感）。
///
/// `SM9 id=...` → true；`Bearer ...` / 空 → false。
pub fn is_sm9_authorization(auth_header: &str) -> bool {
    auth_header
        .trim_start()
        .to_ascii_lowercase()
        .starts_with("sm9 ")
}

/// 从 `Authorization: SM9 id=<identity>` 头解析出 identity。
///
/// 返回纯身份串（不含 `id=` 前缀）。scheme 不是 SM9 或缺 id 则报错。
pub fn parse_sm9_scheme(auth_header: &str) -> PksResult<String> {
    let h = auth_header.trim_start();
    let lower = h.to_ascii_lowercase();
    if !lower.starts_with("sm9 ") {
        return Err(PksError::ValidationError(
            "Authorization 头不是 SM9 scheme".into(),
        ));
    }
    let rest = h[4..].trim_start(); // 跳过 "sm9 "
    let id = rest
        .strip_prefix("id=")
        .ok_or_else(|| PksError::ValidationError("SM9 header missing id= field".into()))?;
    if id.is_empty() {
        return Err(PksError::ValidationError("SM9 identity id is empty".into()));
    }
    Ok(id.trim().to_string())
}

/// 从 HTTP 头解析出的 SM9 凭据（验签前的中间态）。
#[derive(Debug, Clone)]
pub struct Sm9Credential {
    /// 身份串（来自 `SM9 id=`）
    pub id: String,
    /// 时间戳（秒）
    pub timestamp: u64,
    /// nonce（防重放）
    pub nonce: String,
    /// SM9 签名（base64 解码后还原）
    pub signature: Sm9Signature,
    /// 客户端声明的角色（来自 `X-PKS-Roles`，逗号分隔；当前信任，P1 再接目录表强校验）
    pub roles: Vec<String>,
}

/// 集中构造 Sm9Credential（中间件入口）：把各 header 的字符串值解析、组装成凭据。
///
/// - `timestamp` / `nonce`：必需，缺失报错
/// - `signature_b64`：base64 编码的 Sm9Signature 字节（97 字节解码后）
/// - `roles_str`：可选，逗号分隔；缺失视为空角色列表
pub fn build_sm9_credential(
    id: &str,
    timestamp: Option<impl AsRef<str>>,
    nonce: Option<impl AsRef<str>>,
    signature_b64: impl AsRef<str>,
    roles_str: Option<impl AsRef<str>>,
) -> PksResult<Sm9Credential> {
    use base64::Engine;
    let ts_str = timestamp
        .as_ref()
        .ok_or_else(|| PksError::ValidationError("missing X-PKS-Timestamp header".into()))?;
    let timestamp: u64 =
        ts_str.as_ref().trim().parse().map_err(|_| {
            PksError::ValidationError("X-PKS-Timestamp is not a valid integer".into())
        })?;
    let nonce = nonce
        .as_ref()
        .ok_or_else(|| PksError::ValidationError("missing X-PKS-Nonce header".into()))?
        .as_ref()
        .trim()
        .to_string();
    if nonce.is_empty() {
        return Err(PksError::ValidationError("X-PKS-Nonce is empty".into()));
    }
    let sig_bytes = base64::engine::general_purpose::STANDARD
        .decode(signature_b64.as_ref().trim())
        .map_err(|e| {
            PksError::ValidationError(format!("X-PKS-Signature base64 decode failed: {e}"))
        })?;
    let signature = Sm9Signature::from_bytes(&sig_bytes)?;
    let roles = roles_str
        .as_ref()
        .map(|s| {
            s.as_ref()
                .split(',')
                .map(|r| r.trim().to_string())
                .filter(|r| !r.is_empty())
                .collect()
        })
        .unwrap_or_default();
    Ok(Sm9Credential {
        id: id.to_string(),
        timestamp,
        nonce,
        signature,
        roles,
    })
}
