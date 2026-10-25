//! HNSW 核心类型定义
//!
//! 实现成熟度: [Full]
//!
//! 包含 HNSW 向量索引的基础数据结构：
//! - 向量 ID 类型别名
//! - HNSW 节点结构
//! - HNSW 配置结构
//! - HNSW 索引主结构及构造方法
//! - 优化统计结构（FastHnswStats, RevisitingPgStats）

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use super::super::distance::DistanceMetric;

/// 运行时 ef_search 覆盖（plan26 阶段 2b；0 = 未设置，回落 config.ef_search）。
///
/// 只影响搜索宽度（读侧），不触碰索引结构与持久化格式——ef_search 的
/// 持久化语义（hnsw_persist）仍以构建期 config 为准。与 router 层 Ada-ef
/// 动态调参的关系：Ada-ef 覆盖（显式 Some）优先于本静态覆盖。
pub static EF_SEARCH_RUNTIME: AtomicUsize = AtomicUsize::new(0);

/// 生效 ef_search：运行时覆盖优先（>0 时），未覆盖回落构建期配置值。
pub fn effective_ef_search(configured: usize) -> usize {
    let runtime = EF_SEARCH_RUNTIME.load(Ordering::Relaxed);
    if runtime > 0 { runtime } else { configured }
}

/// P0-2 解码缓存失效键计数器：每次邻居结构改动领一个新全局唯一 epoch，
/// 作为线程本地解码缓存（`bitset.rs::DECODE_CACHE`）的失效键。见
/// `HnswIndex::bump_neighbor_epoch` 与 `bitset.rs::DECODE_CACHE`。
pub static NEIGHBOR_EPOCH_COUNTER: AtomicU64 = AtomicU64::new(1);

/// 外部向量 ID
pub type VectorId = u64;
/// 内部节点 ID
pub(crate) type NodeId = u32;
/// LEANN 外部向量加载器回调类型
pub(crate) type VectorLoader = Arc<dyn Fn(VectorId) -> Option<Vec<f32>> + Send + Sync>;

/// HNSW 图中的一个节点
#[derive(Debug, Clone)]
pub(crate) struct HnswNode {
    pub(crate) id: VectorId,
    pub(crate) vector: Vec<f32>,
    /// PQ 压缩编码（enable_pq 后填充，m 字节/向量）
    pub(crate) pq_code: Option<Vec<u8>>,
    /// B-ANN(P0-3) CSR 邻居布局：neighbors_flat 连续存放所有层邻居，
    /// neighbor_offsets[layer]..neighbor_offsets[layer+1] 为第 layer 层切片。
    /// 层数 = level + 1，offsets 长度 = level + 2（offsets[0]=0）。
    /// 未压缩搜索路径（neighbors_compressed=false）零拷贝借用切片；
    /// 压缩路径走 compressed_neighbor_cache（B1 已改密集 Vec），不涉此字段。
    pub(crate) neighbors_flat: Vec<NodeId>,
    pub(crate) neighbor_offsets: Vec<u32>,
    pub(crate) level: usize,
    /// 邻居列表是否已压缩（compress_all_neighbors 后为 true，此时 neighbors_flat 已清空）
    pub(crate) neighbors_compressed: bool,
}

impl HnswNode {
    /// CSR 层切片：第 `layer` 层邻居在 `neighbors_flat` 中的区间（零拷贝借用）。
    #[inline]
    pub(crate) fn layer_neighbors(&self, layer: usize) -> &[NodeId] {
        let start = (*self.neighbor_offsets.get(layer).unwrap_or(&0)) as usize;
        let end = (*self
            .neighbor_offsets
            .get(layer + 1)
            .unwrap_or(&(self.neighbors_flat.len() as u32))) as usize;
        if start <= end && end <= self.neighbors_flat.len() {
            &self.neighbors_flat[start..end]
        } else {
            &[]
        }
    }

    /// 第 `layer` 层邻居数
    #[inline]
    pub(crate) fn layer_len(&self, layer: usize) -> usize {
        self.layer_neighbors(layer).len()
    }

    /// 可变层切片（水印/剪枝等就地修改底层邻居）
    #[inline]
    pub(crate) fn mut_layer_neighbors(&mut self, layer: usize) -> Option<&mut [NodeId]> {
        let start = (*self.neighbor_offsets.get(layer)?) as usize;
        let end = (*self.neighbor_offsets.get(layer + 1)?) as usize;
        if start <= end && end <= self.neighbors_flat.len() {
            Some(&mut self.neighbors_flat[start..end])
        } else {
            None
        }
    }

    /// 层数（= level + 1）；offsets 长度 - 1。取代原 `!neighbors.is_empty()` 语义。
    #[inline]
    pub(crate) fn neighbor_layer_count(&self) -> usize {
        self.neighbor_offsets.len().saturating_sub(1)
    }

    /// 用新邻居替换某一层（保持其它层不变）
    pub(crate) fn set_layer_neighbors(&mut self, layer: usize, new_neighbors: &[NodeId]) {
        let level = self.level as usize;
        let mut new_flat: Vec<NodeId> = Vec::new();
        let mut new_offsets: Vec<u32> = Vec::with_capacity(level + 2);
        new_offsets.push(0);
        for l in 0..=level {
            if l == layer {
                new_flat.extend_from_slice(new_neighbors);
            } else {
                new_flat.extend_from_slice(self.layer_neighbors(l));
            }
            new_offsets.push(new_flat.len() as u32);
        }
        self.neighbors_flat = new_flat;
        self.neighbor_offsets = new_offsets;
    }

    /// 向某层追加一个邻居（其余层偏移 +1）
    pub(crate) fn push_layer_neighbor(&mut self, layer: usize, nb: NodeId) {
        let end = self.neighbor_offsets[layer + 1] as usize;
        self.neighbors_flat.insert(end, nb);
        for o in self.neighbor_offsets.iter_mut().skip(layer + 1) {
            *o += 1;
        }
    }

    /// 从某层删除一个邻居（swap_remove 语义：与层末尾交换后弹出该末尾元素）
    pub(crate) fn swap_remove_layer_neighbor(&mut self, layer: usize, nb: NodeId) {
        let end = self.neighbor_offsets[layer + 1] as usize;
        let start = self.neighbor_offsets[layer] as usize;
        if let Some(pos) = self.neighbors_flat[start..end]
            .iter()
            .position(|&x| x == nb)
        {
            self.neighbors_flat.swap(start + pos, end - 1);
            self.neighbors_flat.remove(end - 1);
            for o in self.neighbor_offsets.iter_mut().skip(layer + 1) {
                *o -= 1;
            }
        }
    }
}

/// HNSW 配置
#[derive(Debug, Clone)]
pub struct HnswConfig {
    pub m: usize,
    pub m0: usize,
    pub ef_construction: usize,
    pub ef_search: usize,
    pub level_mult: f64,
    pub metric: DistanceMetric,
    pub dim: usize,
    /// PQ 压缩子空间数（0 = 不压缩）
    pub pq_m: usize,
    /// L35: SHG 搜索的 patience 参数（连续无改善轮数上限，用于早停）
    pub search_patience: usize,
}

impl Default for HnswConfig {
    fn default() -> Self {
        Self {
            m: 16,
            m0: 32,
            ef_construction: 200,
            ef_search: 100,
            level_mult: 1.0 / (16.0f64).ln(),
            metric: DistanceMetric::Cosine,
            dim: 128,
            pq_m: 0,
            search_patience: 5,
        }
    }
}

/// HNSW 向量索引
///
/// ER2 修复（2026-06-18）：派生 Clone 以支持后台异步优化。
/// 后台线程拿到克隆后独立执行 optimize_fasthnsw/optimize_revisiting_pg，
/// 完成后通过 channel 把优化后的索引回送到前台进行原子替换。
#[derive(Clone)]
pub struct HnswIndex {
    pub(crate) nodes: Vec<Option<HnswNode>>,
    pub(crate) id_map: HashMap<VectorId, NodeId>,
    pub(crate) entry_point: Option<NodeId>,
    pub(crate) max_level: usize,
    pub(crate) config: HnswConfig,
    pub(crate) free_list: Vec<NodeId>,
    /// PQ 码本：pq_m 个子空间，每个子空间 256 个中心
    pub(crate) pq_codebooks: Option<Vec<Vec<Vec<f32>>>>,
    /// 压缩邻居列表缓存（ID 压缩优化，用于持久化和内存节省）
    ///
    /// B-ANN(P0-3): 原 `HashMap<NodeId, …>` 改为按 `node_id` 密集索引的
    /// `Vec<Option<…>>`（`node_id` 与 `nodes` 槽位同索引）。搜索热路径每访问一个
    /// 压缩节点原本要 `HashMap::get`（哈希+链式探测），改为 O(1) 数组下标，
    /// 去掉热路径哈希开销。注意：本字段仅内存表示，persist.rs 不序列化图结构，
    /// 故改动无需格式迁移。
    pub(crate) compressed_neighbor_cache:
        Option<Vec<Option<super::super::id_compression::CompressedNeighborList>>>,
    /// 自上次 optimize_revisiting_pg 以来的插入计数（每 N 次触发一次后置优化）
    pub(crate) insert_count_since_optimize: usize,
    /// B134: LEANN 外部向量加载器 — 当向量被驱逐后，rerank 阶段通过此回调按需加载
    pub(crate) vector_loader: Option<VectorLoader>,
    /// B134: LEANN 已驱逐的向量数量（node.vector 已清空，仅保留 pq_code）
    pub(crate) leann_evicted_count: usize,
    /// 已删除节点的墓碑集合（惰性清理：remove 时不扫描 compressed_neighbor_cache，
    /// 而是在解压邻居列表时过滤；compress_all_neighbors 时统一清理）
    pub(crate) tombstoned_nodes: HashSet<NodeId>,
    /// P0-2 解码缓存失效键：每次邻居结构改动（`bump_neighbor_epoch`）领全局唯一新值，
    /// 线程本地解码缓存据此整体失效。详见 `bitset.rs::DECODE_CACHE`。
    pub(crate) neighbor_epoch: u64,
}

impl HnswIndex {
    /// 创建新的 HNSW 索引
    pub fn new(config: HnswConfig) -> Self {
        Self {
            nodes: Vec::new(),
            id_map: HashMap::new(),
            entry_point: None,
            max_level: 0,
            config,
            free_list: Vec::new(),
            pq_codebooks: None,
            compressed_neighbor_cache: None,
            insert_count_since_optimize: 0,
            vector_loader: None,
            leann_evicted_count: 0,
            tombstoned_nodes: HashSet::new(),
            neighbor_epoch: NEIGHBOR_EPOCH_COUNTER.fetch_add(1, Ordering::Relaxed),
        }
    }

    /// P0-2：邻居结构改动后使线程本地解码缓存失效。
    ///
    /// 采用全局唯一 epoch（每次改动领新值）作为 `bitset.rs::DECODE_CACHE` 的失效键。
    /// 比 instance_id+gen 简洁且无 clone 毒化边角：clone 共享 epoch，但任一方改动即领新
    /// 唯一 epoch，绝不与兄弟 clone 的（epoch,data）碰撞。
    #[inline]
    pub(crate) fn bump_neighbor_epoch(&mut self) {
        self.neighbor_epoch = NEIGHBOR_EPOCH_COUNTER.fetch_add(1, Ordering::Relaxed);
    }

    /// 返回索引中向量数量
    pub fn len(&self) -> usize {
        self.id_map.len()
    }

    /// 返回索引是否为空
    pub fn is_empty(&self) -> bool {
        self.id_map.is_empty()
    }

    /// 根据外部 ID 获取存储的向量引用（用于减少 clone）
    pub fn get(&self, id: VectorId) -> Option<&Vec<f32>> {
        let nid = self.id_map.get(&id)?;
        self.nodes.get(*nid as usize)?.as_ref().map(|n| &n.vector)
    }

    /// 返回当前索引的配置引用
    pub fn config(&self) -> &HnswConfig {
        &self.config
    }

    /// 获取节点邻居列表（兼容压缩缓存）
    ///
    /// 优先从 compressed_neighbor_cache 解压，如果缓存不存在或节点不在缓存中，
    /// 则返回节点的原始 neighbors[0]（底层邻居列表）。
    /// 这是 ID 压缩功能的接入点，确保搜索路径能正确处理压缩邻居列表。
    pub(super) fn get_neighbors_layer(&self, node_id: NodeId, layer: usize) -> Option<Vec<u32>> {
        // 1. 尝试从压缩缓存解压
        if let Some(cache) = &self.compressed_neighbor_cache
            && let Some(Some(cnl)) = cache.get(node_id as usize)
        {
            let mut decompressed = cnl.decompress_layer(layer);
            // 惰性清理：过滤已删除节点的引用
            if !self.tombstoned_nodes.is_empty() {
                decompressed.retain(|x| !self.tombstoned_nodes.contains(x));
            }
            if !decompressed.is_empty() {
                return Some(decompressed);
            }
        }

        // 2. 降级到原始 neighbors 字段（CSR 切片）
        let node = self.nodes.get(node_id as usize)?.as_ref()?;
        if layer < node.neighbor_layer_count() {
            // 🔴-18.53 修复：原始邻居 fallback 也需过滤墓碑节点。
            // 原实现只压缩缓存路径 retain——fallback 路径返回已删节点，
            // 导致压缩缓存缺失时搜索看到不同邻居集。
            let mut neighbors = node.layer_neighbors(layer).to_vec();
            if !self.tombstoned_nodes.is_empty() {
                neighbors.retain(|x| !self.tombstoned_nodes.contains(x));
            }
            Some(neighbors)
        } else {
            None
        }
    }
}

/// FastHNSW 优化统计
#[derive(Debug, Clone)]
pub struct FastHnswStats {
    pub pruned_edges: usize,
    pub added_bi_edges: usize,
    pub total_edges: usize,
}

/// Revisiting PG Construction 优化统计
#[derive(Debug, Clone)]
pub struct RevisitingPgStats {
    pub total_pruned: usize,
    pub total_bidirectional: usize,
    pub total_edges: usize,
}
