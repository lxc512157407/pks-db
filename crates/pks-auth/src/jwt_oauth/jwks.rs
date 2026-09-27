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

#[cfg(test)]
mod killer_tests {
    use super::*;

    /// 变异杀手（2026-09-26 第四批）：select_key 三面 + set/count 往返。
    #[test]
    fn killer_select_key_three_faces() {
        set_jwks_keys(vec![
            JwksKey { kid: Some("a".into()), pem: "p1".into() },
            JwksKey { kid: Some("b".into()), pem: "p2".into() },
        ]);
        assert_eq!(select_key(Some("a")).unwrap().pem, "p1", "kid 精确匹配");
        assert!(select_key(Some("zz")).is_none(), "未知 kid None");
        assert!(select_key(None).is_none(), "无 kid 且多钥 → 不可定位");
        set_jwks_keys(vec![JwksKey { kid: Some("only".into()), pem: "p3".into() }]);
        assert_eq!(jwks_key_count(), 1);
        assert_eq!(select_key(None).unwrap().pem, "p3", "无 kid 单钥 fallback");
        set_jwks_keys(vec![]);
        assert_eq!(jwks_key_count(), 0);
        assert!(select_key(None).is_none(), "空钥集恒 None");
    }
}
