//! config::env_override 不变量测试（铁律 29 阶段 2 加固）
//! proptest ≥3：合法值覆盖、缺省保留默认、非法值拒绝。config 模块阶段 2 可选，加固后可 ✅。

use std::collections::HashMap;

use proptest::prelude::*;

use pks_db::config::env_override::{apply_env_overrides_with, EnvReader};
use pks_db::config::PksConfig;

struct MockEnv(HashMap<String, String>);
impl MockEnv {
    fn new() -> Self {
        Self(HashMap::new())
    }
    fn set(mut self, k: &str, v: impl Into<String>) -> Self {
        self.0.insert(k.into(), v.into());
        self
    }
}
impl EnvReader for MockEnv {
    fn get_var(&self, key: &str) -> Option<String> {
        self.0.get(key).cloned()
    }
}

proptest! {
    /// 不变量 1：合法数值覆盖对应配置字段
    #[test]
    fn valid_region_size_overrides_default(val in 1u64..5_000_000u64) {
        let env = MockEnv::new().set("PKS_BITCASK_REGION_SIZE_MB", val.to_string());
        let mut cfg = PksConfig::default();
        apply_env_overrides_with(&mut cfg, &env).unwrap();
        prop_assert_eq!(cfg.bitcask.region_size_mb, val);
    }

    /// 不变量 2：未设变量 → 字段保持默认
    #[test]
    fn absent_var_keeps_default(val in 1u64..5_000_000u64) {
        let env = MockEnv::new().set("PKS_BITCASK_FLUSH_INTERVAL_MS", val.to_string());
        let mut cfg = PksConfig::default();
        let default_region = cfg.bitcask.region_size_mb;
        apply_env_overrides_with(&mut cfg, &env).unwrap();
        // 设了 flush_interval，但 region_size 未设 → 保持默认
        prop_assert_eq!(cfg.bitcask.region_size_mb, default_region);
        prop_assert_eq!(cfg.bitcask.flush_interval_ms, val);
    }

    /// 不变量 3：非法（非数字）值 → Err，不静默回退
    #[test]
    fn non_numeric_value_is_rejected(bad in "[^0-9]{1,8}") {
        let env = MockEnv::new().set("PKS_BITCASK_REGION_SIZE_MB", bad);
        let mut cfg = PksConfig::default();
        prop_assert!(apply_env_overrides_with(&mut cfg, &env).is_err());
    }
}
