//! JWKS/验签密钥配置——静态 PEM/DER RSA 公钥集合与 kid 选择。

use serde::{Deserialize, Serialize};

// ── JWKS / 公钥配置 ─────────────────────────────────────────────────────

/// 单个验签密钥（P0b 只支持静态配置的 PEM/DER RSA 公钥；JWKS URL 拉取留 P1）。
#[derive(Debug, Clone)]
pub struct JwksKey {
    /// RFC 7517 `kid`；None = 该密钥匹配一切 kid 的 token（单密钥部署形态）
    pub kid: Option<String>,
    /// PEM 编码 RSA 公钥（RS256 验签用）
    pub pem: String,
}

/// 进程级验签密钥仓（管理面经 [`set_jwks_keys`] 配置/轮换）。
static JWKS: once_cell::sync::Lazy<parking_lot::RwLock<Vec<JwksKey>>> =
    once_cell::sync::Lazy::new(|| parking_lot::RwLock::new(Vec::new()));

/// 配置/轮换验签密钥（整体替换，轮换 = 换入新列表即旧 kid 失效）。
pub fn set_jwks_keys(keys: Vec<JwksKey>) {
    *JWKS.write() = keys;
}

/// 当前密钥数（运维面健康检查用；0 = 未配置，authenticate 全拒）。
pub fn jwks_key_count() -> usize {
    JWKS.read().len()
}

/// 按 kid 选验签密钥（auth.rs 兄弟模块用；不 pub 到模块外，密钥细节不出 jwt_oauth）。
pub(super) fn select_key(kid: Option<&str>) -> Option<JwksKey> {
    let keys = JWKS.read();
    match kid {
        // token 带 kid：精确匹配；不带 kid：单密钥部署才可定位。
        Some(k) => keys
            .iter()
            .find(|key| key.kid.as_deref() == Some(k))
            .cloned(),
        None if keys.len() == 1 => keys.first().cloned(),
        _ => None,
    }
}
