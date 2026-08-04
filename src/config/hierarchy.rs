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
use crate::storage::binary_codec::pks_codec;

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
        crate::storage::io_util::pks_atomic_write(path.as_ref(), &bytes)
            .map_err(|e| PksError::ConfigError(format!("分层配置写入失败: {}", e)))?;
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
