//! L0 身份模型 —— Principal（已验证主体）（Plan34：自 src/auth/principal.rs 下沉）
//!
//! Principal 是权限系统里"谁"的抽象。**只有经过 L0 认证（SM9 签名 / API Key 等）
//! 验证通过后，才构造 Principal**；未经认证的自报身份（如旧 `req.via.agent_id`）
//! 不构成 Principal。这是修复"身份自报"地基漏洞的核心约束。
//!
//! 下沉原因（Plan34 hooks 前置④）：hooks（HookCtx.principal）与 auth/distributed/
//! mcp/ffi 多域共同引用的线上身份契约。Credential/CredentialKind（认证凭证，
//! 依赖 subtle/crypto）留 auth 域。
//!
//! 四类主体覆盖四种部署形态的全部调用方（见设计文档 §1、§5）。

use std::fmt;

// ── 内置角色名常量（Plan34 随 Principal 下沉；rbac 其余角色名单量留 auth）──

/// 超管（短路授权，等价现有全局 API Key 持有者）
pub const BUILTIN_SUPER_ADMIN: &str = "super_admin";
/// 公共（最小权限，匿名主体默认）
pub const BUILTIN_PUBLIC: &str = "public";

/// 主体类型
///
/// 决定凭证机制与默认权限粒度。映射四种部署形态：
/// - `Agent` → AI 原生形态（SM9 签名认证 + 操作白名单）
/// - `Service` → 传统/分布式形态的服务账号（API Key）
/// - `User` → 传统形态的人类用户（密码/JWT）
/// - `Node` → 分布式形态的集群节点（SM9 节点身份 + mTLS）
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum PrincipalKind {
    User,
    ServiceAccount,
    Agent,
    Node,
}

impl fmt::Display for PrincipalKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PrincipalKind::User => write!(f, "user"),
            PrincipalKind::ServiceAccount => write!(f, "service"),
            PrincipalKind::Agent => write!(f, "agent"),
            PrincipalKind::Node => write!(f, "node"),
        }
    }
}

/// 已验证主体 —— 权限系统里"谁"的权威表示
///
/// 不变式：存在 `Principal` 即代表身份已通过 L0 认证验证。
/// 构造它的唯一合法途径是 `Sm9Authenticator::verify_request`（或后续的
/// API Key / 密码认证器）。
///
/// Serialize/Deserialize（手写，见下方 to/from_forward_json）：仅供**集群内部转发**
/// （grpc_node_client 把原始用户 Principal 注入 DSQP body 的 `via_principal`
/// 字段，Leader 侧还原 task-local，闸门按原始用户鉴权而非集群身份——防受限
/// 用户经 Follower 转发提权）。不用 derive：项目 serde 为精简 feature 编译，
/// derive 生成的 visit_array 等符号会链接失败（LNK2019 实测）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Principal {
    /// 唯一标识。SM9 场景下即签名 id（如 `"agent-xyz@tenant1"`）。
    pub id: String,
    /// 主体类型
    pub kind: PrincipalKind,
    /// 多租户作用域（P2 启用 RLS 行过滤时使用）。
    /// 建议编码进 SM9 id（`agent@org@tenant`），认证即绑定租户。
    pub tenant_id: Option<String>,
    /// 持有的角色名（对应 `rbac::Role::name`）。
    pub roles: Vec<String>,
    /// 是否启用（禁用主体即时拒绝）
    pub enabled: bool,
}

impl Principal {
    /// 超管（bootstrap）—— 等价现有全局 `PKS_SERVER_API_KEY` 持有者。
    /// 用于非破坏升级与系统初始化。
    pub fn super_admin(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            kind: PrincipalKind::User,
            tenant_id: None,
            roles: vec![BUILTIN_SUPER_ADMIN.to_string()],
            enabled: true,
        }
    }

    /// 匿名主体 —— 嵌入式场景或认证未启用时使用。
    /// 持有 `public` 角色（仅最小权限）。
    pub fn anonymous() -> Self {
        Self {
            id: "anonymous".to_string(),
            kind: PrincipalKind::User,
            tenant_id: None,
            roles: vec![BUILTIN_PUBLIC.to_string()],
            enabled: true,
        }
    }

    /// 是否持有某角色
    pub fn has_role(&self, role: &str) -> bool {
        self.roles.iter().any(|r| r == role)
    }

    /// 是否为超管（短路授权）
    pub fn is_super_admin(&self) -> bool {
        self.has_role(BUILTIN_SUPER_ADMIN)
    }

    // ── 集群内部转发的显式序列化（不实现 serde trait）──────────────────
    //
    // 供 grpc_node_client 注入 DSQP body 的 `via_principal` 字段 + Leader 侧
    // （http_dsqp::extract_via_principal）还原。**故意不 impl serde trait**：
    // 项目 serde 为精简 feature 编译，任何形式的 trait 实现（derive/手写均实测）
    // 都会引入 visit_array 等符号导致 LNK2019/LNK1120。手工 JSON 构造零依赖。

    /// 转发用 JSON（id/kind/tenant_id/roles/enabled 全字段）。
    pub fn to_forward_json(&self) -> serde_json::Value {
        serde_json::json!({
            "id": self.id,
            "kind": self.kind.to_string(),
            "tenant_id": self.tenant_id,
            "roles": self.roles,
            "enabled": self.enabled,
        })
    }

    /// 从转发 JSON 还原。字段缺失/类型不符 → None（调用方按无身份处理，
    /// fail-closed 由闸门兜底）。
    pub fn from_forward_json(v: &serde_json::Value) -> Option<Self> {
        let obj = v.as_object()?;
        let id = obj.get("id")?.as_str()?.to_string();
        let kind = match obj.get("kind").and_then(|k| k.as_str()) {
            Some("service") => PrincipalKind::ServiceAccount,
            Some("agent") => PrincipalKind::Agent,
            Some("node") => PrincipalKind::Node,
            _ => PrincipalKind::User,
        };
        let tenant_id = obj
            .get("tenant_id")
            .and_then(|t| t.as_str())
            .map(|s| s.to_string());
        let roles = obj
            .get("roles")
            .and_then(|r| r.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|r| r.as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let enabled = obj.get("enabled").and_then(|e| e.as_bool()).unwrap_or(true);
        Some(Principal {
            id,
            kind,
            tenant_id,
            roles,
            enabled,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn principal_super_admin_and_anonymous() {
        let admin = Principal::super_admin("root");
        assert!(admin.is_super_admin());
        assert_eq!(admin.kind, PrincipalKind::User);

        let anon = Principal::anonymous();
        assert!(!anon.is_super_admin());
        assert!(anon.has_role(BUILTIN_PUBLIC));
    }

    #[test]
    fn forward_json_roundtrip() {
        let p = Principal {
            id: "agent-1@t1".into(),
            kind: PrincipalKind::Agent,
            tenant_id: Some("t1".into()),
            roles: vec!["agent_scoped".into()],
            enabled: true,
        };
        let json = p.to_forward_json();
        let back = Principal::from_forward_json(&json).expect("roundtrip 应成功");
        assert_eq!(back, p);
    }
}
