use super::super::art::ArtNode;
use super::super::gpl::LinearSegment;
/// ALT-Index 配置和统计定义
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// ALT-Index 配置
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AltIndexConfig {
    /// GPL 分割最大允许误差
    pub max_error: usize,
    /// 是否在查找时使用 ART 回退
    pub use_art_fallback: bool,
}

impl Default for AltIndexConfig {
    fn default() -> Self {
        AltIndexConfig {
            max_error: 8,
            use_art_fallback: true,
        }
    }
}

/// ALT-Index 统计信息
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AltIndexStats {
    pub num_segments: usize,
    pub num_keys: usize,
    pub learned_hits: u64,
    pub art_hits: u64,
    pub learned_ratio: f64,
}

/// ALT-Index 内部数据
pub(crate) struct AltIndexData {
    /// 当前可供查询使用的 GPL 分割线性段
    pub(crate) active_segments: Vec<LinearSegment>,
    /// 当前可供查询使用的 ART 层
    pub(crate) active_art: ArtNode,
    /// 原始数据
    pub(crate) data: BTreeMap<i64, usize>,
    /// 配置
    pub(crate) config: AltIndexConfig,
    /// 是否需要重建索引
    pub(crate) dirty: bool,
    /// 自上次 build() 以来的脏操作数（insert/remove）
    /// 用于增量重建阈值判断，避免少量写入触发 O(n) 全量重建
    pub(crate) dirty_count: usize,
    /// 是否正在重建新索引
    pub(crate) rebuilding: bool,
    /// 统计：学习型索引命中次数
    pub(crate) learned_hits: u64,
    /// 统计：ART 回退次数
    pub(crate) art_hits: u64,
}
