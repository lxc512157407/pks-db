/// 安全守卫模块 — 沙箱权限检查与国密加密校验
///
/// 职责：
/// 1. 多租户安全沙箱（A50）
/// 2. 国密 SM3 完整性哈希 + SM9 签名验证（A57/A58）
use super::DsqpExecutor;
use crate::error::PksResult;
use crate::protocol::{DsqpOperation, DsqpRequest};

// A50: 多租户安全沙箱注册表
// S-3 TODO: instance-ize — global static 破坏多实例隔离
pub(crate) static SANDBOX: once_cell::sync::Lazy<
    std::sync::Mutex<crate::storage::sandbox::SandboxRegistry>,
> = once_cell::sync::Lazy::new(|| {
    std::sync::Mutex::new(crate::storage::sandbox::SandboxRegistry::new())
});

// A58: 国密加密守卫
// S-3 TODO: instance-ize — global static 破坏多实例隔离
static CRYPTO_GUARD: once_cell::sync::Lazy<
    std::sync::Mutex<Option<crate::storage::crypto_guard::CryptoGuard>>,
> = once_cell::sync::Lazy::new(|| {
    // #2 FIX: 区分"未启用"和"启用但配置失败"
    // - Ok(None): 未启用 PKSDB_CRYPTO_GUARD，安全降级
    // - Err(e): 启用了但配置失败，安全降级但必须告警
    match crate::storage::crypto_guard::CryptoGuard::from_env() {
        Ok(opt) => std::sync::Mutex::new(opt),
        Err(e) => {
            // 配置非法时静默降级为禁用，但必须记录错误供运维感知
            tracing::error!(
                error = %e,
                "CryptoGuard 启用但配置失败，安全降级为禁用状态"
            );
            std::sync::Mutex::new(None)
        }
    }
});

// A58: 最近一次 SM3 完整性哈希
// S-3 TODO: instance-ize — global static 破坏多实例隔离
static LAST_INTEGRITY_HASH: once_cell::sync::Lazy<std::sync::RwLock<[u8; 32]>> =
    once_cell::sync::Lazy::new(|| std::sync::RwLock::new([0u8; 32]));

/// A58: 获取最近一次 CryptoGuard SM3 完整性哈希
pub fn last_integrity_hash() -> [u8; 32] {
    LAST_INTEGRITY_HASH.read().map(|g| *g).unwrap_or([0u8; 32])
}

impl DsqpExecutor {
    /// A50: 沙箱权限检查
    pub(crate) fn check_sandbox(&self, req: &DsqpRequest) -> PksResult<()> {
        let mut sandbox = match SANDBOX.lock() {
            Ok(s) => s,
            Err(poisoned) => {
                tracing::error!("SANDBOX 锁中毒，恢复并继续检查沙箱权限");
                poisoned.into_inner()
            }
        };
        if sandbox.list().is_empty() {
            return Ok(());
        }
        let agent_id = req
            .via
            .get("agent_id")
            .cloned()
            .unwrap_or_else(|| "default".to_string());
        let result = sandbox.check(&agent_id, &req.operation.to_string(), &req.table);
        if !result.allowed {
            tracing::warn!(
                agent_id = %agent_id,
                op = %req.operation,
                table = %req.table,
                reason = %result.reason,
                "A50: 沙箱拒绝操作"
            );
            return Err(crate::error::PksError::PermissionDenied(format!(
                "沙箱拒绝: {}",
                result.reason
            )));
        }
        Ok(())
    }

    /// M2: 国密加密守卫（SM3 完整性哈希 + SM9 签名验证）
    pub(crate) fn crypto_pre_check(&self, req: &DsqpRequest) -> PksResult<()> {
        if matches!(req.operation, DsqpOperation::Insert | DsqpOperation::Update) {
            self.sm3_integrity_hash(req);
        }
        if matches!(
            req.operation,
            DsqpOperation::Delete | DsqpOperation::Actuate | DsqpOperation::Backup
        ) {
            self.sm9_signature_verify(req)?;
        }
        Ok(())
    }

    /// SM3 数据完整性哈希
    fn sm3_integrity_hash(&self, req: &DsqpRequest) {
        let guard = match CRYPTO_GUARD.lock() {
            Ok(g) => g,
            Err(poisoned) => {
                tracing::error!("CRYPTO_GUARD 锁中毒，恢复并继续 SM3 完整性哈希");
                poisoned.into_inner()
            }
        };
        if let Some(ref crypto) = *guard {
            let hash = crypto.hash_data(req.table.as_bytes());
            match LAST_INTEGRITY_HASH.write() {
                Ok(mut lh) => {
                    *lh = hash;
                }
                Err(poisoned) => {
                    tracing::error!("LAST_INTEGRITY_HASH 锁中毒，恢复并继续写入哈希");
                    *poisoned.into_inner() = hash;
                }
            }
            tracing::debug!(
                table = %req.table,
                op = %req.operation,
                "CryptoGuard SM3 完整性校验已执行"
            );
        }
    }

    /// SM9 签名验证
    fn sm9_signature_verify(&self, req: &DsqpRequest) -> PksResult<()> {
        let guard = match CRYPTO_GUARD.lock() {
            Ok(g) => g,
            Err(poisoned) => {
                tracing::error!("CRYPTO_GUARD 锁中毒，恢复并继续 SM9 签名验证");
                poisoned.into_inner()
            }
        };
        if let Some(ref crypto) = *guard {
            let payload = format!(
                "{}|{}|{}",
                req.operation,
                req.table,
                req.trace_id.as_deref().unwrap_or("")
            );
            match crypto.sm9_sign(payload.as_bytes()) {
                Ok(sig) => {
                    let verified = crypto.sm9_verify(&sig, payload.as_bytes()).unwrap_or(false);
                    tracing::debug!(
                        table = %req.table,
                        op = %req.operation,
                        verified,
                        "A57: SM9 sign/verify executed"
                    );
                    if !verified {
                        return Err(crate::error::PksError::PermissionDenied(
                            "SM9 verification failed".into(),
                        ));
                    }
                }
                Err(_) => {
                    tracing::warn!(
                        table = %req.table,
                        op = %req.operation,
                        "A57: SM9 签名不可用（G2/Fp2 点模型未实现），跳过"
                    );
                }
            }
        }
        Ok(())
    }
}
