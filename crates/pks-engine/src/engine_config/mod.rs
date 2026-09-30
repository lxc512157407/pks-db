/// PKS-DB 引擎配置接入模块
///
/// 提供 PksDb::open_with_config 和 export_config，将 PksConfig 与引擎实例关联。
use std::sync::Arc;

use crate::auth::RoleRegistry;
use crate::auth::rbac::RbacAuthorizer;
use crate::config::{ConfigApplyReport, ConfigFieldFailure, PksConfig};
use crate::error::{PksError, PksResult};
use crate::plugin::{PluginRegistry, PluginRegistryExt};
#[cfg(feature = "ai-native")]
use crate::storage::auto_embed::{AutoEmbedManager, EmbedPreset};

use super::PksDb;
#[cfg(feature = "ai-native")]
use std::str::FromStr;

/// 从配置初始化 AutoEmbedManager
#[cfg(feature = "ai-native")]
fn init_embed_manager(config: &PksConfig) -> AutoEmbedManager {
    let embed_config = &config.embed;

    // 尝试解析 provider
    if let Ok(preset) = EmbedPreset::from_str(&embed_config.provider) {
        match preset {
            EmbedPreset::Dummy => {
                return AutoEmbedManager::new_dummy(embed_config.dimension.max(256));
            }
            EmbedPreset::Passthrough => {
                return AutoEmbedManager::new();
            }
            _ => {
                // 远程服务预设
                if let Some(service_config) =
                    embed_config.get_service_config(&embed_config.provider)
                {
                    match service_config.to_remote_config() {
                        Ok(remote_config) => {
                            // plan23 接线：[embed.<service>].max_retries 应用到 provider
                            //（0/未设 = 单次尝试，B127 fail-fast 语义不变）
                            let max_retries = service_config.max_retries.unwrap_or(0);
                            let mut mgr = AutoEmbedManager::new();
                            mgr.set_provider(Box::new(
                                crate::storage::auto_embed::RemoteProvider::new(remote_config)
                                    .with_max_retries(max_retries),
                            ));
                            return mgr;
                        }
                        Err(e) => {
                            tracing::warn!(
                                provider = %embed_config.provider,
                                error = %e,
                                "embed service init failed, using dummy"
                            );
                        }
                    }
                }
            }
        }
    }

    // 默认使用 Dummy
    tracing::info!(
        dimension = embed_config.dimension.max(256),
        "no embed service configured, using DummyProvider"
    );
    AutoEmbedManager::new_dummy(embed_config.dimension.max(256))
}

// ===== 模块拆分（2026-09-26，自原 966 行单文件按层拆出）=====
// 配置打开/导出/更新入口（open_with_config/export/update/config）
mod config_api;
// apply_config 全量应用
mod apply;
// apply_config_diff 差量应用
mod apply_diff;
// 自由函数（record_outcome/parse_rls_mode/apply_rls_mode/revert_failed_fields）
mod config_utils;

pub use config_api::*;
pub use config_utils::*;
pub(crate) use apply::*;
pub(crate) use apply_diff::*;

#[cfg(test)]
mod revert_failed_fields_tests;
