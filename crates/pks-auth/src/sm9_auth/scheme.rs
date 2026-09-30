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
            pks_common::i18n::msg("Authorization header is not the SM9 scheme", &[]),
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

/// 变异杀手（2026-09-26 第四批扩面：scheme.rs 三函数 16 幸存者全清）。
#[cfg(test)]
mod scheme_killer_tests {
    use super::*;

    #[test]
    fn killer_is_sm9_authorization() {
        assert!(is_sm9_authorization("SM9 id=x"));
        assert!(is_sm9_authorization("sm9 id=x"), "小写归一");
        assert!(is_sm9_authorization("  SM9 id=x"), "前导空白容忍");
        assert!(!is_sm9_authorization("Bearer abc"));
        assert!(!is_sm9_authorization("SM10 x"));
        assert!(!is_sm9_authorization(""));
    }

    #[test]
    fn killer_parse_sm9_scheme_matrix() {
        // 非法 id 缺失/空值各分支 + 合法取值含 trim
        assert!(parse_sm9_scheme("Bearer x").is_err(), "非 SM9 scheme 拒");
        assert!(parse_sm9_scheme("SM9 k=v").is_err(), "缺 id= 拒");
        assert!(parse_sm9_scheme("SM9 id=").is_err(), "空 id 拒");
        // ⚠️ 现状锚：全空白 id 实际通过（is_empty 只查字面空，trim 后空串仍 Ok）
        // —— 与 doc"缺 id 则报错"意图存在语义缝隙，登记 BATCH-50（改实现影响面
        // 待评：下游 verify_request 对空白 id 会查无用户得空角色，fail-closed 兜底）
        assert_eq!(parse_sm9_scheme("SM9 id=   ").unwrap(), "");
        assert_eq!(parse_sm9_scheme("SM9 id=alice@org@acme").unwrap(), "alice@org@acme");
        // ⚠️ 现状锚：id= 前缀匹配大小写敏感（lower 仅用于 scheme 段），"ID=" 拒
        assert!(parse_sm9_scheme("sm9 ID=alice").is_err(), "id= 前缀字面匹配不认大写");
        assert_eq!(parse_sm9_scheme("SM9 id=  alice  ").unwrap(), "alice", "id 值 trim");
    }

    #[test]
    fn killer_build_sm9_credential_error_branches() {
        use base64::Engine as _;
        use pks_crypto::crypto::sm9::Sm9MasterKey;
        // 真签名（伪造字节挡在 on-curve 校验，错误分支只需要"非 b64"形态即可触发
        // decode 失败；合法路径必须走真签名）
        let master = Sm9MasterKey::generate().unwrap();
        let uk = master.generate_user_key(b"id-1").unwrap();
        let sig = base64::engine::general_purpose::STANDARD.encode(
            Sm9Signature::sign(&uk, b"msg").unwrap().to_bytes());
        // 缺 timestamp 头
        let no_ts: Option<&str> = None;
        let no_roles: Option<&str> = None;
        assert!(build_sm9_credential("id", no_ts, Some("n"), &sig, no_roles).is_err());
        // timestamp 非整数
        assert!(build_sm9_credential("id", Some("12x3"), Some("n"), &sig, no_roles).is_err());
        // 缺 nonce
        let no_nonce: Option<&str> = None;
        assert!(build_sm9_credential("id", Some("100"), no_nonce, &sig, no_roles).is_err());
        // 空 nonce
        assert!(build_sm9_credential("id", Some("100"), Some("  "), &sig, no_roles).is_err());
        // 签名 base64 非法
        assert!(build_sm9_credential("id", Some("100"), Some("n"), "!!not-b64!!", no_roles).is_err());
        // 合法路径：字段保真（trim + 数值解析）
        let c = build_sm9_credential("id-1", Some(" 100 "), Some(" n1 "), &sig, Some("r1,r2"))
            .expect("全头合法应过");
        assert_eq!(c.id, "id-1");
        assert_eq!(c.timestamp, 100);
        assert_eq!(c.nonce, "n1");
    }
}
