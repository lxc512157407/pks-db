use crate::hooks::PksHook;

// ── JWT/OAuth 认证钩子（plan24 P0b，auth-oauth 门控）────────────────────

/// JWT/OAuth 外部身份认证钩子（plan24 P0b，feature `auth-oauth` 门控）。
///
/// # 挂载点语义
///
/// override **② on_access**（认证之前，凡到即记）——这是认证类横切能力的
/// 合法挂载位：请求到达时，凭证（`AccessCtx.credential`，未验签的
/// Authorization 原值）在此可见。两种结果：
///
/// - **Attempt 阶段 + Bearer 凭证**：执行验签 → 映射表查询 → 目录权威化，
///   成功则把 Principal 经 [`authenticate_credential`] 返回给调用方由其
///   scope 进 task-local（与 SM9 中间件 scope 语义一致）；失败返回错误类别，
///   调用方按需回 401。
/// - 其余阶段/无 Bearer：零操作（on_access 本职=记录，本钩子的记录职责是
///   oauth 面认证事件 warn 日志）。
///
/// # 为什么做成插件
///
/// AGENTS.md 核心范式「插件优先」：JWT 认证是与 SM9/APIKey 并列的第三条
/// 认证路径。主路径（http_security）不 import 任何 JWT 类型——安装即生效
/// （`with(Arc::new(JwtAuthHook))` 挂上 registry），不安装即不存在。
/// HTTP 边界经 `db.hook_registry()` 通用面调用 [`authenticate_credential`]，
/// 无注册实例时返回 None = oauth 面关闭（回落既有 APIKey/SM9 链）。
#[cfg(feature = "auth-oauth")]
pub struct JwtAuthHook;

#[cfg(feature = "auth-oauth")]
impl JwtAuthHook {
    pub fn new() -> Self {
        Self
    }

    /// 提取 Authorization 头的 Bearer 部分（RFC 6750 scheme 大小写不敏感）。
    fn bearer_of(credential: &str) -> Option<&str> {
        if credential.len() >= 7 && credential[..7].eq_ignore_ascii_case("Bearer ") {
            Some(&credential[7..])
        } else {
            None
        }
    }

    /// Bearer JWT → 已验证本地 Principal（oauth 面；其余链放行用）。
    ///
    /// - 未配置 JWKS / credential 非 Bearer / 非 JWT 形态 → Ok(None)：
    ///   oauth 面对此凭证沉默，调用方继续走 APIKey/SM9 既有链。
    /// - JWT 形态（三段式点分）但验证失败 → Err(原因)：fail-closed，
    ///   **不得**回落全局 Key 兜底（否则无效 token 以 super_admin 通过——
    ///   token-identity-map §4 攻击矩阵"无效 token 提权"项）。
    pub fn authenticate_credential(
        &self,
        credential: &str,
    ) -> Option<Result<pks_auth::Principal, pks_auth::JwtAuthError>> {
        let token = Self::bearer_of(credential)?;
        // 不像 JWT 的凭证（无点分结构）不是 oauth 面的事——沉默放行既有链
        if token.matches('.').count() != 2 {
            return None;
        }
        match pks_auth::authenticate_bearer(token) {
            Ok(p) => Some(Ok(p)),
            Err(pks_auth::JwtAuthError::NotConfigured) => None, // oauth 面未配置=不存在
            Err(e) => {
                tracing::warn!(error = %e, "jwt_oauth: Bearer authentication rejected");
                Some(Err(e))
            }
        }
    }
}

#[cfg(feature = "auth-oauth")]
impl Default for JwtAuthHook {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "auth-oauth")]
impl PksHook for JwtAuthHook {
    fn name(&self) -> &'static str {
        "jwt_oauth"
    }

    /// ② 访问记录：记录 oauth 认证事件（成功/失败各一条安全日志）。
    ///
    /// 实际的身份注入不由本方法做——on_access 返回 ()，无法把 Principal
    /// 交给调用方 scope。身份入口是 [`Self::authenticate_credential`]（HTTP
    /// 边界在 Attempt 前显式调一次），本方法只补"凡到即记"的审计侧。
    fn on_access(&self, ctx: &crate::hooks::AccessCtx, result: crate::hooks::AccessResult) {
        // 只对携带 Bearer 凭证的请求有意义；SM9/APIKey 形态静默（各有专司）。
        if Self::bearer_of(&ctx.credential).is_none() {
            return;
        }
        match result {
            crate::hooks::AccessResult::Success => tracing::debug!(
                target = "security",
                path = %ctx.path,
                principal = ctx.principal_id.as_deref().unwrap_or(""),
                "jwt_oauth: authenticated access"
            ),
            crate::hooks::AccessResult::AuthFailed => tracing::warn!(
                target = "security",
                path = %ctx.path,
                "jwt_oauth: Bearer authentication failed (auth_failed)"
            ),
            _ => {}
        }
    }
}
