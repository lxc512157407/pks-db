/// 配置分层查找：global / instance / table 三级覆盖
///
/// 序列化分层（DSQP 铁律：接口层文本、操作层二进制）：
/// - `PksConfig` 的 `load/save` 走 TOML（接口层，给用户看）
/// - `ConfigHierarchy` 的 `save_binary/load_binary` 走 `pks_codec`（操作层，内部落盘）
use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::PksConfig;
use super::r#override::ConfigOverride;
use crate::error::{PksError, PksResult};
use pks_common::pks_codec;

/// 分层配置：支持 global / instance / table 三级覆盖
///
/// 查找顺序：table > instance > global。
/// instance/table 层使用 `ConfigOverride`，以 `Option<T>` 精确表达
/// "显式设置"（Some）与"未设置"（None），避免默认值误覆盖。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ConfigHierarchy {
    /// 全局默认配置
    pub global: PksConfig,
    /// 实例级覆盖（按实例名）
    pub instance: HashMap<String, ConfigOverride>,
    /// 表级覆盖（按表名）
    pub table: HashMap<String, ConfigOverride>,
}

impl ConfigHierarchy {
    /// 创建仅含全局配置的分层结构
    pub fn new(global: PksConfig) -> Self {
        Self {
            global,
            instance: HashMap::new(),
            table: HashMap::new(),
        }
    }

    /// 注册实例级覆盖
    pub fn set_instance(&mut self, name: &str, config: ConfigOverride) {
        self.instance.insert(name.to_string(), config);
    }

    /// 注册表级覆盖
    pub fn set_table(&mut self, name: &str, config: ConfigOverride) {
        self.table.insert(name.to_string(), config);
    }

    /// 获取 effective 配置：table > instance > global
    pub fn get(&self, instance: Option<&str>, table: Option<&str>) -> PksConfig {
        let with_instance = instance
            .and_then(|n| self.instance.get(n))
            .map(|o| o.apply(&self.global))
            .unwrap_or_else(|| self.global.clone());

        table
            .and_then(|n| self.table.get(n))
            .map(|o| o.apply(&with_instance))
            .unwrap_or(with_instance)
    }

    /// 将分层配置以二进制（pks_codec / postcard）写入文件（操作层接口）
    ///
    /// 用于持久化 instance/table 级覆盖，重启后可由 `load_binary` 恢复。
    /// 不走 TOML/JSON 文本格式——操作层铁律：序列化只在接口层发生。
    /// 错误通过 #[from] Postcard 传播，保留完整 source 链（铁律 19）。
    pub fn save_binary<P: AsRef<Path>>(&self, path: P) -> PksResult<()> {
        let bytes = pks_codec::serialize(self)?;
        // 审计 10 🟠-3：分层配置（instance/table 覆盖）断电丢失防护，改用 atomic_write
        pks_common::io_util::pks_atomic_write(path.as_ref(), &bytes)
            .map_err(|e| PksError::ConfigError(format!("layered config write failed: {}", e)))?;
        Ok(())
    }

    /// 从二进制（pks_codec / postcard）文件加载分层配置（操作层接口）
    ///
    /// 与 `save_binary` 配对，恢复此前落盘的 global + instance + table 三级状态。
    /// 错误通过 #[from] Postcard 传播，保留完整 source 链（铁律 19）。
    pub fn load_binary<P: AsRef<Path>>(path: P) -> PksResult<Self> {
        let bytes = std::fs::read(path.as_ref())?;
        let hierarchy: ConfigHierarchy = pks_codec::deserialize(&bytes)?;
        Ok(hierarchy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::override_types::BitcaskConfigOverride;
    use tempfile::TempDir;

    /// ConfigHierarchy::new 仅 global
    #[test]
    fn test_hierarchy_new_only_global() {
        let global = PksConfig::default();
        let hierarchy = ConfigHierarchy::new(global.clone());

        assert_eq!(hierarchy.global, global);
        assert!(hierarchy.instance.is_empty());
        assert!(hierarchy.table.is_empty());
    }

    /// set_instance / set_table 注册
    #[test]
    fn test_hierarchy_set_instance_and_table() {
        let hierarchy = ConfigHierarchy::new(PksConfig::default());

        let mut override_inst = ConfigOverride::default();
        override_inst.bitcask = Some(BitcaskConfigOverride { region_size_mb: Some(256), ..Default::default() });

        let mut override_tbl = ConfigOverride::default();
        override_tbl.bitcask = Some(BitcaskConfigOverride { region_size_mb: Some(512), ..Default::default() });

        let mut h = hierarchy;
        h.set_instance("inst1", override_inst.clone());
        h.set_table("tbl1", override_tbl.clone());

        assert!(h.instance.contains_key("inst1"));
        assert!(h.table.contains_key("tbl1"));
    }

    /// get 优先级：table > instance > global
    #[test]
    fn test_hierarchy_get_priority() {
        let mut global = PksConfig::default();
        global.bitcask.region_size_mb = 128;

        let mut hierarchy = ConfigHierarchy::new(global);

        // instance 覆盖
        let mut override_inst = ConfigOverride::default();
        override_inst.bitcask = Some(BitcaskConfigOverride { region_size_mb: Some(256), ..Default::default() });
        hierarchy.set_instance("inst1", override_inst);

        // table 覆盖
        let mut override_tbl = ConfigOverride::default();
        override_tbl.bitcask = Some(BitcaskConfigOverride { region_size_mb: Some(512), ..Default::default() });
        hierarchy.set_table("tbl1", override_tbl);

        // 全局查找
        let cfg = hierarchy.get(None, None);
        assert_eq!(cfg.bitcask.region_size_mb, 128);

        // instance 覆盖
        let cfg = hierarchy.get(Some("inst1"), None);
        assert_eq!(cfg.bitcask.region_size_mb, 256);

        // table 覆盖（优先级最高）
        let cfg = hierarchy.get(Some("inst1"), Some("tbl1"));
        assert_eq!(cfg.bitcask.region_size_mb, 512);

        // table 单独覆盖
        let cfg = hierarchy.get(None, Some("tbl1"));
        assert_eq!(cfg.bitcask.region_size_mb, 512);
    }

    /// get 未定义的 instance/table 返回 global
    #[test]
    fn test_hierarchy_get_missing_returns_global() {
        let mut global = PksConfig::default();
        global.bitcask.region_size_mb = 128;

        let hierarchy = ConfigHierarchy::new(global);

        let cfg = hierarchy.get(Some("unknown_inst"), Some("unknown_tbl"));
        assert_eq!(cfg.bitcask.region_size_mb, 128);
    }

    /// ConfigHierarchy Clone
    #[test]
    fn test_hierarchy_clone() {
        let hierarchy = ConfigHierarchy::new(PksConfig::default());
        let cloned = hierarchy.clone();
        assert_eq!(cloned.global, hierarchy.global);
    }

    /// ConfigHierarchy Default
    #[test]
    fn test_hierarchy_default() {
        let hierarchy = ConfigHierarchy::default();
        assert_eq!(hierarchy.global, PksConfig::default());
    }
}
