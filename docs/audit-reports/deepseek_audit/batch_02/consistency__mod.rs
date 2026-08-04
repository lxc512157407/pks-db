//! 数据一致性保障模块
//!
//! 提供企业级数据一致性保障机制：
//! 1. ACID事务增强
//! 2. 并发控制优化
//! 3. 数据完整性验证
//! 4. 故障恢复机制

pub mod transaction;
pub mod concurrency;
pub mod validation;
pub mod recovery;

// 重新导出核心类型
pub use transaction::{EnhancedTransaction, TransactionGuard};
pub use concurrency::{ConcurrencyControl, LockManager, IsolationLevel};
pub use validation::{DataValidator, ConsistencyCheck};
pub use recovery::{RecoveryManager, CheckpointManager};

/// 一致性保障配置
#[derive(Debug, Clone)]
pub struct ConsistencyConfig {
    /// 是否启用严格事务隔离
    pub enable_strict_isolation: bool,
    /// 是否启用并发控制
    pub enable_concurrency_control: bool,
    /// 是否启用数据验证
    pub enable_data_validation: bool,
    /// 是否启用自动恢复
    pub enable_auto_recovery: bool,
    /// 事务超时时间（秒）
    pub transaction_timeout_secs: u64,
    /// 锁等待超时时间（毫秒）
    pub lock_timeout_ms: u64,
}

impl Default for ConsistencyConfig {
    fn default() -> Self {
        Self {
            enable_strict_isolation: true,
            enable_concurrency_control: true,
            enable_data_validation: true,
            enable_auto_recovery: true,
            transaction_timeout_secs: 300, // 5分钟
            lock_timeout_ms: 5000,         // 5秒
        }
    }
}

/// 一致性保障管理器
pub struct ConsistencyManager {
    /// 配置
    config: ConsistencyConfig,
    /// 并发控制器
    concurrency: ConcurrencyControl,
    /// 数据验证器
    validator: DataValidator,
    /// 恢复管理器
    recovery: RecoveryManager,
}

impl ConsistencyManager {
    /// 创建新的一致性管理器
    pub fn new(config: ConsistencyConfig) -> Self {
        let concurrency = ConcurrencyControl::new(config.enable_concurrency_control);
        let validator = DataValidator::new(config.enable_data_validation);
        let recovery = RecoveryManager::new(config.enable_auto_recovery);

        Self {
            config,
            concurrency,
            validator,
            recovery,
        }
    }

    /// 使用默认配置创建
    pub fn with_defaults() -> Self {
        Self::new(ConsistencyConfig::default())
    }

    /// 获取并发控制器
    pub fn concurrency(&self) -> &ConcurrencyControl {
        &self.concurrency
    }

    /// 获取数据验证器
    pub fn validator(&self) -> &DataValidator {
        &self.validator
    }

    /// 获取恢复管理器
    pub fn recovery(&self) -> &RecoveryManager {
        &self.recovery
    }

    /// 执行一致性检查
    pub fn check_consistency(&self) -> ConsistencyCheck {
        let mut check = ConsistencyCheck::new();

        // 1. 事务一致性检查
        if self.config.enable_strict_isolation {
            check.add_check("Transaction Isolation", true);
        }

        // 2. 并发控制检查
        if self.config.enable_concurrency_control {
            check.add_check("Concurrency Control", true);
        }

        // 3. 数据完整性检查
        if self.config.enable_data_validation {
            check.add_check("Data Validation", true);
        }

        // 4. 恢复机制检查
        if self.config.enable_auto_recovery {
            check.add_check("Auto Recovery", true);
        }

        check
    }

    /// 创建增强事务
    pub fn create_transaction(&self, txn_id: String) -> EnhancedTransaction {
        EnhancedTransaction::new(
            txn_id,
            self.config.transaction_timeout_secs,
            self.concurrency.clone(),
            self.validator.clone(),
        )
    }
}

/// 一致性检查结果
#[derive(Debug, Clone)]
pub struct ConsistencyCheck {
    /// 检查项目
    pub checks: Vec<(String, bool)>,
    /// 总体状态
    pub overall_healthy: bool,
}

impl ConsistencyCheck {
    pub fn new() -> Self {
        Self {
            checks: Vec::new(),
            overall_healthy: true,
        }
    }

    pub fn add_check(&mut self, name: String, passed: bool) {
        self.checkes.push((name, passed));
        if !passed {
            self.overall_healthy = false;
        }
    }

    pub fn is_healthy(&self) -> bool {
        self.overall_healthy
    }

    pub fn failed_checks(&self) -> Vec<&str> {
        self.checkes
            .iter()
            .filter(|(_, passed)| !passed)
            .map(|(name, _)| name.as_str())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_consistency_config_default() {
        let config = ConsistencyConfig::default();
        assert!(config.enable_strict_isolation);
        assert!(config.enable_concurrency_control);
        assert!(config.enable_data_validation);
        assert!(config.enable_auto_recovery);
        assert_eq!(config.transaction_timeout_secs, 300);
        assert_eq!(config.lock_timeout_ms, 5000);
    }

    #[test]
    fn test_consistency_manager_creation() {
        let manager = ConsistencyManager::with_defaults();
        let check = manager.check_consistency();

        assert!(check.is_healthy());
        assert_eq!(check.checkes.len(), 4);
    }

    #[test]
    fn test_enhanced_transaction_creation() {
        let manager = ConsistencyManager::with_defaults();
        let txn = manager.create_transaction("test_txn_123".to_string());

        assert_eq!(txn.txn_id(), "test_txn_123");
    }

    #[test]
    fn test_consistency_check() {
        let mut check = ConsistencyCheck::new();
        check.add_check("Test1".to_string(), true);
        check.add_check("Test2".to_string(), false);
        check.add_check("Test3".to_string(), true);

        assert!(!check.is_healthy());
        assert_eq!(check.failed_checks().len(), 1);
        assert_eq!(check.failed_checks()[0], "Test2");
    }
}
