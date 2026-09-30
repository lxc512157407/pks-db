//! 节点身份认证配置与认证器（P3：分布式节点间通信 SM9 签名）
//!
//! 为 `ReplicationTransport` / `NodeRpcClient` 提供可选的 SM9 签名认证层。
//!
//! ## 设计
//!
//! - `NodeAuthConfig`：启动时注入，包含本节点身份、集群 master_public、对端身份表
//! - `NodeAuthenticator`：发送/接收时调用，封装签名与验签
//! - `AuthenticatedTransport`：包装 `ReplicationTransport`，在 send/on_message 上追加签名验证
//!
//! ## 安全边界
//!
//! - 本模块只做"签名/验签 + 身份绑定"，不做"授权决策"（授权仍在 executor 层由 RBAC 处理）
//! - 私钥由外部 KMS/环境变量注入，本模块不接触明文私钥

use std::sync::Arc;

use parking_lot::RwLock;

use crate::auth::sm9_node::{NodeIdentity, SignedNodeMessage};
use crate::crypto::sm9::{EcPoint2, Sm9UserKey};
use crate::distributed::types::NodeId;
use crate::error::PksResult;

// ──────────────────────────────────────────────────────────────────────────────
// NodeAuthConfig
// ──────────────────────────────────────────────────────────────────────────────

/// 节点认证配置（启动时构造，注入到 Transport / RPC 层）
///
/// 私钥（`local_user_key`）由 KGC 为 `local_identity.ibe_id` 派生，启动时从
/// KMS/环境变量注入。未配置私钥的节点只能验签（Follower-only / 只读对端），
/// 不能发送带签名的消息。
pub struct NodeAuthConfig {
    /// 本节点身份
    pub local_identity: NodeIdentity,
    /// 本节点 SM9 用户私钥（签名用；未配置则本节点不签名，仅验签对端）
    pub local_user_key: Option<Sm9UserKey>,
    /// 集群 SM9 master_public（用于验签）
    pub master_public: EcPoint2,
    /// 已知对端节点身份映射（NodeId -> NodeIdentity）
    pub peer_identities: RwLock<std::collections::HashMap<NodeId, NodeIdentity>>,
    /// 消息有效期窗口（秒，与用户认证一致）
    pub replay_window_secs: u64,
    /// 🟠-3 修复（batch 07 审计）：允许未签名对端直连（滚动升级兼容）。
    ///
    /// 生产集群全量启用 SM9 后应保持 `false`（默认）。
    /// 滚动升级期间部分旧节点尚未支持 SM9 签名，设为 `true` 可避免 401 断连；
    /// 升级完成后应立即关掉，恢复强制验签。
    pub allow_legacy_unsigned: bool,
}

impl Clone for NodeAuthConfig {
    /// 手动实现 Clone：RwLock 不派生 Clone，需读出内部 HashMap 再克隆。
    fn clone(&self) -> Self {
        Self {
            local_identity: self.local_identity.clone(),
            local_user_key: self.local_user_key.clone(),
            master_public: self.master_public,
            peer_identities: RwLock::new(self.peer_identities.read().clone()),
            replay_window_secs: self.replay_window_secs,
            allow_legacy_unsigned: self.allow_legacy_unsigned,
        }
    }
}

impl NodeAuthConfig {
    /// 创建最小配置（仅本节点 + master_public，对端身份后续动态注册）
    pub fn new(local_identity: NodeIdentity, master_public: EcPoint2) -> Arc<Self> {
        Arc::new(Self {
            local_identity,
            local_user_key: None,
            master_public,
            peer_identities: RwLock::new(std::collections::HashMap::new()),
            replay_window_secs: 3_600,
            allow_legacy_unsigned: false,
        })
    }

    /// 注入本节点 SM9 用户私钥（启用出站签名）
    pub fn with_local_user_key(self: Arc<Self>, key: Sm9UserKey) -> Arc<Self> {
        // Arc::try_unwrap 失败时克隆内部值（已派生 Clone）
        let mut s = Arc::try_unwrap(self).unwrap_or_else(|arc| (*arc).clone());
        s.local_user_key = Some(key);
        Arc::new(s)
    }

    /// 注册对端节点身份
    pub fn with_peer(self: Arc<Self>, node_id: NodeId, identity: NodeIdentity) -> Arc<Self> {
        self.peer_identities.write().insert(node_id, identity);
        self
    }

    /// 设置重放窗口（秒）
    pub fn with_replay_window(self: Arc<Self>, window_secs: u64) -> Arc<Self> {
        let mut s = Arc::try_unwrap(self).unwrap_or_else(|arc| (*arc).clone());
        s.replay_window_secs = window_secs;
        Arc::new(s)
    }

    /// 根据 NodeId 查找对端身份
    pub fn peer_identity(&self, node_id: NodeId) -> Option<NodeIdentity> {
        self.peer_identities.read().get(&node_id).cloned()
    }
}

// ──────────────────────────────────────────────────────────────────────────────
// NodeAuthenticator
// ──────────────────────────────────────────────────────────────────────────────

/// 节点认证器（发送/接收时调用）
pub struct NodeAuthenticator {
    config: Arc<NodeAuthConfig>,
    /// 接收侧共享 nonce 去重窗（本认证器实例一窗；有界 + 过期清扫，
    /// 实现/坑位见 pks-auth sm9_auth::ReplayWindow——🟠-2 已修内存膨胀）。
    replay: crate::auth::sm9_auth::ReplayWindow,
}

impl NodeAuthenticator {
    /// 基于配置创建认证器
    pub fn new(config: Arc<NodeAuthConfig>) -> Self {
        Self {
            config: config.clone(),
            replay: crate::auth::sm9_auth::ReplayWindow::new(config.replay_window_secs),
        }
    }

    /// 自定义 nonce 去重窗口容量语义（测试收紧/放宽用）
    #[allow(dead_code)]
    pub fn with_replay_window(mut self, window_secs: u64) -> Self {
        self.replay = crate::auth::sm9_auth::ReplayWindow::new(window_secs);
        self
    }

    /// 发送方：对消息体签名（返回 `SignedNodeMessage`，调用方负责序列化到 transport）
    ///
    /// 未配置 `local_user_key` 时返回错误（本节点无签名能力）。
    pub fn sign_message(&self, body: Vec<u8>, now_secs: u64) -> PksResult<SignedNodeMessage> {
        let key = self.config.local_user_key.as_ref().ok_or_else(|| {
            crate::error::PksError::InvalidOperation(
                pks_common::i18n::msg(
                    "SM9 user private key not configured on this node; cannot sign outbound messages",
                    &[],
                )
                .into(),
            )
        })?;
        SignedNodeMessage::sign(self.config.local_identity.clone(), body, key, now_secs)
    }

    /// 接收方：验签 + 校验发送方身份是否在允许列表中
    ///
    /// 返回 `Ok(remote_node_id)` 表示验签通过且对端身份可信。
    /// 含共享 nonce 去重：同一消息（合法签名）在本认证器上二次投递被拒。
    pub fn verify_message(&self, msg: &SignedNodeMessage) -> PksResult<NodeId> {
        msg.verify_with_replay(
            &self.config.master_public,
            self.config.replay_window_secs,
            &self.replay,
        )?;

        let peers = self.config.peer_identities.read();
        for (node_id, identity) in peers.iter() {
            if identity == &msg.from {
                return Ok(*node_id);
            }
        }

        Err(crate::error::PksError::PermissionDenied(
            pks_common::i18n::msg(
                "unknown node identity: {0} (not in the peer_identities allowlist)",
                &[&format!("{:?}", msg.from)],
            ),
        ))
    }

    /// 🟠-3 辅助：是否允许未签名对端直连（滚动升级兼容）。
    pub fn allow_legacy_unsigned(&self) -> bool {
        self.config.allow_legacy_unsigned
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::sm9::Sm9MasterKey;

    fn setup() -> (Sm9MasterKey, Arc<NodeAuthConfig>, NodeIdentity) {
        let master = Sm9MasterKey::generate().expect("KGC 主密钥生成");
        let identity = NodeIdentity::new("node-1", "node-1@cluster");
        let config = NodeAuthConfig::new(identity.clone(), master.master_public)
            .with_peer(NodeId::new(1), identity.clone());
        (master, config, identity)
    }

    /// 验签成功且对端在允许列表 → 返回对应 NodeId
    #[test]
    fn verify_message_accepts_signed_known_peer() {
        let (master, config, _identity) = setup();
        let key = master
            .generate_user_key(b"node-1@cluster")
            .expect("用户私钥派生");
        let config = config.with_local_user_key(key);

        let auth = NodeAuthenticator::new(config);
        let now = crate::auth::sm9_auth::now_secs();
        let msg = auth.sign_message(b"payload".to_vec(), now).unwrap();
        let node = auth.verify_message(&msg).expect("验签应通过");
        assert_eq!(node, NodeId::new(1));
    }

    /// 重放：同一消息二次投递必须被拒（nonce 去重在认证器共享窗上生效）
    #[test]
    fn verify_message_rejects_replay() {
        let (master, config, _identity) = setup();
        let key = master
            .generate_user_key(b"node-1@cluster")
            .expect("用户私钥派生");
        let config = config.with_local_user_key(key);

        let auth = NodeAuthenticator::new(config);
        let now = crate::auth::sm9_auth::now_secs();
        let msg = auth.sign_message(b"payload".to_vec(), now).unwrap();

        auth.verify_message(&msg).expect("首次应通过");
        let err = auth.verify_message(&msg);
        assert!(err.is_err(), "同 nonce 二次投递必须被拒（重放攻击面）");
    }

    /// 未知身份（验签通过但不在 peer_identities）→ 拒绝
    #[test]
    fn verify_message_rejects_unknown_identity() {
        let (master, config, _identity) = setup();
        let key2 = master.generate_user_key(b"rogue@cluster").unwrap();
        // 签名者身份未注册进 peer 表
        let rogue = NodeIdentity::new("node-9", "rogue@cluster");
        let now = crate::auth::sm9_auth::now_secs();
        let msg =
            crate::auth::sm9_node::SignedNodeMessage::sign(rogue, b"payload".to_vec(), &key2, now)
                .unwrap();

        let auth = NodeAuthenticator::new(config);
        let err = auth.verify_message(&msg);
        assert!(err.is_err(), "未知节点身份必须被拒");
    }
}
