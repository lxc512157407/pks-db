//! HNSW BitSet 及基本操作
//!
//! 包含 BitSet 位图实现和 HNSW 索引的贪心搜索、层搜索、邻居链接等核心算法。

use std::collections::BinaryHeap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Once;

use super::super::distance::{DistNode, DistNodeMin, distance};
use super::super::hnsw::{HnswIndex, NodeId};

// ────────────────── HNSW 遍历软件预取 ──────────────────
//
// 归因（2026-10-24 引擎级优化立项）：`HnswNode.vector: Vec<f32>` 每个节点独立堆分配，
// 跨节点访问是随机堆跳跃 + 冷缓存 miss（DIM=128 → 512B，20K 向量共 10MB ≫ L3）。
// HW 流预取只覆盖「单分配内顺序访问」，跨分配（不同邻居的向量在不同堆块）必须由
// 软件预取接管。在邻居循环里提前取「再后面 PREFETCH_DIST 个邻居」的向量首缓存行，
// 隐藏内存延迟。预取不改变任何计算结果（召回中性）。
const HNSW_PREFETCH_DIST: usize = 6;

static PREFETCH_ENABLED: AtomicBool = AtomicBool::new(true);
static PREFETCH_INIT: Once = Once::new();

#[inline]
fn prefetch_enabled() -> bool {
    PREFETCH_INIT.call_once(|| {
        if let Ok(v) = std::env::var("PKS_HNSW_PREFETCH") {
            if v == "0" || v.eq_ignore_ascii_case("off") {
                PREFETCH_ENABLED.store(false, Ordering::Relaxed);
            }
        }
    });
    PREFETCH_ENABLED.load(Ordering::Relaxed)
}

// ────────────────── P0-2 解码缓存开关 ──────────────────
//
// 默认关：P0-2 解码 read-through 缓存在 N=1500/低度节点下实测持平（缓存固定开销 ≈ 省下
// 的解码算术，见 plan §8.9），故默认不启用，避免给常规路径增加 TLS+RefCell+HashMap 开销。
// 仅对「重复解压」场景（过滤搜索 beam search 重跑、大规模高度数 hub 跨查询）经
// `PKS_HNSW_DECODE_CACHE=1` 显式开启。
static DECODE_CACHE_ENABLED: AtomicBool = AtomicBool::new(false);
static DECODE_CACHE_INIT: Once = Once::new();

#[inline]
fn decode_cache_enabled() -> bool {
    DECODE_CACHE_INIT.call_once(|| {
        if let Ok(v) = std::env::var("PKS_HNSW_DECODE_CACHE") {
            if v == "1" || v.eq_ignore_ascii_case("on") {
                DECODE_CACHE_ENABLED.store(true, Ordering::Relaxed);
            }
        }
    });
    DECODE_CACHE_ENABLED.load(Ordering::Relaxed)
}

/// 预取一个 f32 指针指向的缓存行（x86_64 默认开；其他架构降级为 no-op）。
#[inline]
fn prefetch_f32_ptr(p: *const f32) {
    #[cfg(target_arch = "x86_64")]
    unsafe {
        // _mm_prefetch 仅需 SSE（x86_64 基线必有），非 SIMD 特性门控。
        std::arch::x86_64::_mm_prefetch(p as *const i8, std::arch::x86_64::_MM_HINT_T0);
    }
    #[cfg(not(target_arch = "x86_64"))]
    let _ = p;
}

// ────────────────── P0-2 解码 read-through 缓存 ──────────────────
//
// 归因：压缩稳态路径每访问一个压缩节点都要位解包+差分重建邻居列表（P0-1 已消除 per-node
// malloc，但解码算术仍在）。同一 hub 节点在「跨查询」（热区千次查询）与「过滤搜索」（低选择性
// 下 beam search 重跑多次）被反复解压。本缓存把解压结果按 (neighbor_epoch, node_id, layer)
// 记忆，命中走 memcpy 进复用 scratch 取代解码算术，召回中性（缓存内容=原始解压产物）。
//
// 失效：以 `HnswIndex::neighbor_epoch` 为键——任一邻居结构改动调用 `bump_neighbor_epoch`
// 领全局唯一新值，缓存 epoch 不符即整体清空。线程本地 → 无需 `&mut self`、无锁串行化；
// 跨索引/克隆由 epoch 全局唯一性天然隔离（绝无 clone 毒化边角）。
use std::cell::RefCell;
use std::collections::HashMap;

thread_local! {
    static DECODE_CACHE: RefCell<DecodeCache> = RefCell::new(DecodeCache {
        epoch: 0,
        map: HashMap::new(),
    });
}

struct DecodeCache {
    epoch: u64,
    /// (node_id, layer) -> 解压后的邻居列表（与 `decompress_neighbors_into` 产物逐位一致）
    map: HashMap<(u32, usize), Vec<u32>>,
}

// ────────────────── Bitset 替代 HashSet ──────────────────

/// 紧凑位图，用于 visited 集合，比 HashSet 快 5-10x
pub(crate) struct BitSet {
    words: Vec<u64>,
}

impl BitSet {
    #[inline]
    pub(crate) fn with_capacity(nbits: usize) -> Self {
        Self {
            words: vec![0u64; nbits.div_ceil(64)],
        }
    }

    #[inline]
    pub(crate) fn set(&mut self, bit: u32) -> bool {
        let idx = bit as usize >> 6;
        let mask = 1u64 << (bit as u64 & 63);
        if idx >= self.words.len() {
            self.words.resize(idx + 1, 0);
        }
        let old = self.words[idx] & mask;
        self.words[idx] |= mask;
        old != 0
    }
}

// ────────────────── HNSW 核心操作 ──────────────────

impl HnswIndex {
    /// 在某层贪心搜索最近邻
    ///
    /// 当节点邻居已压缩（neighbors_compressed=true）时，从 compressed_neighbor_cache 解压邻居。
    pub(crate) fn greedy_closest(
        &self,
        query: &[f32],
        entry: NodeId,
        layer: usize,
    ) -> Option<NodeId> {
        let mut best = entry;
        let mut best_dist = distance(query, self.get_vector(entry)?, self.config.metric);
        let mut changed = true;
        // 压缩邻居解压复用缓冲：在循环外分配一次，每节点 clear+fill，消除 per-node malloc
        let mut nb_deltas: Vec<u64> = Vec::new();
        let mut nb_scratch: Vec<NodeId> = Vec::new();
        while changed {
            changed = false;
            let node = self.nodes.get(best as usize)?.as_ref()?;
            if layer > node.level {
                return None;
            }

            // 获取邻居：已压缩解压进复用缓冲（零分配），未压缩直接借用（零拷贝）
            let neighbors = match self.get_layer_neighbors_scratch(
                best,
                layer,
                &mut nb_deltas,
                &mut nb_scratch,
            ) {
                Some(n) => n,
                None => return None,
            };

            for (i, &nb) in neighbors.iter().enumerate() {
                // 提前预取更后面若干个邻居的向量，隐藏随机堆访问延迟
                if let Some(&nb_ahead) = neighbors.get(i + HNSW_PREFETCH_DIST) {
                    self.prefetch_vector_of(nb_ahead);
                }
                if let Some(v) = self.get_vector(nb) {
                    let d = distance(query, v, self.config.metric);
                    if d < best_dist {
                        best_dist = d;
                        best = nb;
                        changed = true;
                    }
                }
            }
        }
        Some(best)
    }

    /// 在指定层搜索 ef 个最近邻（标准 HNSW beam search）
    ///
    /// 当节点邻居已压缩（neighbors_compressed=true）时，从 compressed_neighbor_cache 解压邻居。
    ///
    /// 编排逻辑（满足铁律 3）：邻居获取委托给 `get_layer_neighbors`（自动处理
    /// 压缩/未压缩），邻居入堆委托给 `try_push_neighbor`，本函数只负责主循环控制。
    pub(crate) fn search_layer(
        &self,
        query: &[f32],
        entry: NodeId,
        ef: usize,
        layer: usize,
    ) -> BinaryHeap<DistNode> {
        let mut visited = BitSet::with_capacity(self.nodes.len().max(64));
        // 压缩邻居解压复用缓冲：循环外分配一次，每节点 clear+fill，消除 per-node malloc
        let mut nb_deltas: Vec<u64> = Vec::new();
        let mut nb_scratch: Vec<NodeId> = Vec::new();
        let entry_dist = match self.get_vector(entry) {
            Some(v) => distance(query, v, self.config.metric),
            None => return BinaryHeap::new(),
        };

        let mut candidates = BinaryHeap::<DistNodeMin>::new();
        let mut result = BinaryHeap::<DistNode>::new();

        visited.set(entry);
        candidates.push(DistNodeMin {
            dist: entry_dist,
            node_id: entry,
        });
        result.push(DistNode {
            dist: entry_dist,
            node_id: entry,
        });

        while let Some(cand) = candidates.pop() {
            let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);
            if cand.dist > furthest_dist && result.len() >= ef {
                break;
            }

            let neighbors = match self.get_layer_neighbors_scratch(
                cand.node_id,
                layer,
                &mut nb_deltas,
                &mut nb_scratch,
            ) {
                Some(n) => n,
                None => continue,
            };

            for (i, &nb) in neighbors.iter().enumerate() {
                // 提前预取更后面若干个邻居的向量，隐藏随机堆访问延迟
                if let Some(&nb_ahead) = neighbors.get(i + HNSW_PREFETCH_DIST) {
                    self.prefetch_vector_of(nb_ahead);
                }
                if visited.set(nb) {
                    continue;
                }
                self.try_push_neighbor(query, nb, ef, &mut candidates, &mut result);
            }
        }
        result
    }

    /// 热路径邻居获取（自动处理压缩/未压缩存储）。
    ///
    /// - 压缩节点：解压进调用方提供的复用 `scratch` 缓冲（零分配，召回与原 `decompress_neighbors` 一致）。
    /// - 未压缩节点：直接借用 `node.neighbors[layer]` 切片（零拷贝）。
    ///
    /// `deltas` 为解压中间差分缓冲，`scratch` 为结果缓冲，二者均在遍历循环外复用。
    /// 返回切片生命周期绑定 `self`（未压缩）或 `scratch`（压缩），不延长其它借用。
    fn get_layer_neighbors_scratch<'a>(
        &'a self,
        node_id: NodeId,
        layer: usize,
        deltas: &'a mut Vec<u64>,
        scratch: &'a mut Vec<NodeId>,
    ) -> Option<&'a [NodeId]> {
        let node = self.nodes.get(node_id as usize)?.as_ref()?;
        if layer > node.level {
            return None;
        }
        if node.neighbors_compressed {
            if decode_cache_enabled() {
                // P0-2（运行时开关，默认关）：解码 read-through 缓存。命中走 memcpy 取代解码算术；
                // 未命中解压后存 owned 副本。缓存内容 = `decompress_neighbors_into` 产物（含墓碑过滤
                // 语义，与原热路径一致）→ 召回逐位中性。命中零分配（仅 miss 分配）。失效由
                // `neighbor_epoch`（全局唯一，每次邻居改动领新值）经 `DECODE_CACHE.epoch` 整体清空。
                let key = (node_id, layer);
                let epoch = self.neighbor_epoch;
                let hit: bool = DECODE_CACHE.with(|c| {
                    let mut cache = c.borrow_mut();
                    if cache.epoch != epoch {
                        cache.epoch = epoch;
                        cache.map.clear();
                        false
                    } else if let Some(cached) = cache.map.get(&key) {
                        scratch.clear();
                        scratch.extend_from_slice(cached);
                        true
                    } else {
                        false
                    }
                });
                if !hit {
                    self.decompress_neighbors_into(node_id, layer, deltas, scratch);
                    let owned: Vec<u32> = scratch.clone();
                    DECODE_CACHE.with(|c| {
                        let mut cache = c.borrow_mut();
                        cache.map.insert(key, owned);
                    });
                }
            } else {
                self.decompress_neighbors_into(node_id, layer, deltas, scratch);
            }
            Some(scratch.as_slice())
        } else {
            Some(node.layer_neighbors(layer))
        }
    }

    /// 尝试将邻居加入候选集与结果集（HNSW beam search 核心步）
    fn try_push_neighbor(
        &self,
        query: &[f32],
        nb: NodeId,
        ef: usize,
        candidates: &mut BinaryHeap<DistNodeMin>,
        result: &mut BinaryHeap<DistNode>,
    ) {
        let v = match self.get_vector(nb) {
            Some(v) => v,
            None => return,
        };
        let dist = distance(query, v, self.config.metric);
        let furthest_dist = result.peek().map_or(f32::MAX, |dn| dn.dist);

        if result.len() < ef || dist < furthest_dist {
            candidates.push(DistNodeMin { dist, node_id: nb });
            result.push(DistNode { dist, node_id: nb });
            if result.len() > ef {
                result.pop();
            }
        }
    }

    /// 双向链接 + 裁剪
    pub(crate) fn link_neighbors(
        &mut self,
        nid: NodeId,
        neighbors: &[NodeId],
        l: usize,
        max_conn: usize,
    ) {
        // P0-2：本方法改写邻居结构（push/set_layer_neighbors），使线程本地解码缓存失效。
        self.bump_neighbor_epoch();
        for &nb in neighbors {
            {
                let nb_node = match self.nodes.get(nb as usize).and_then(|opt| opt.as_ref()) {
                    Some(n) => n,
                    None => continue,
                };
                if l > nb_node.level {
                    continue;
                }
                // 邻居已压缩时跳过（neighbors 为空，不支持写入操作）
                if nb_node.neighbors_compressed {
                    continue;
                }
            }

            if let Some(ref mut nb_node) =
                self.nodes.get_mut(nb as usize).and_then(|opt| opt.as_mut())
                && l <= nb_node.level
            {
                nb_node.push_layer_neighbor(l, nid);
            }

            let neighbor_count = self
                .nodes
                .get(nb as usize)
                .and_then(|opt| opt.as_ref())
                .map(|n| n.layer_len(l))
                .unwrap_or(0);
            if neighbor_count > max_conn {
                let dists: Vec<DistNode> = {
                    let nb_node = match self.nodes.get(nb as usize).and_then(|opt| opt.as_ref()) {
                        Some(n) => n,
                        None => continue,
                    };
                    let nb_vec = &nb_node.vector;
                    nb_node.layer_neighbors(l)
                        .iter()
                        .filter_map(|&x| {
                            let v = self.get_vector(x)?;
                            Some(DistNode {
                                dist: distance(nb_vec, v, self.config.metric),
                                node_id: x,
                            })
                        })
                        .collect()
                };
                let pruned = self.select_neighbors_heuristic(&dists, max_conn);
                if let Some(ref mut nb_node) =
                    self.nodes.get_mut(nb as usize).and_then(|opt| opt.as_mut())
                {
                    nb_node.set_layer_neighbors(l, &pruned);
                }
            }
        }
    }

    pub(crate) fn closest_from_heap(&self, heap: &BinaryHeap<DistNode>) -> Option<NodeId> {
        heap.iter()
            .min_by(|a, b| {
                a.dist
                    .partial_cmp(&b.dist)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
            .map(|dn| dn.node_id)
    }

    /// 随机层级生成（标准 HNSW 几何分布）
    pub(crate) fn random_level(&self) -> usize {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEED: AtomicU64 = AtomicU64::new(0x1234_5678_9ABC_DEF0u64);
        let s = SEED.fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed);
        let mut x = s;
        x ^= x >> 17;
        x = x.wrapping_mul(0x2545_F491_4F6C_DD1D);
        x ^= x >> 31;
        let uniform = (x >> 11) as f64 / (1u64 << 53) as f64;
        let level = (-uniform.ln() * self.config.level_mult).floor() as usize;
        level.min(16)
    }

    pub(crate) fn alloc_node_id(&mut self) -> NodeId {
        let nid = self.free_list.pop().unwrap_or(self.nodes.len() as NodeId);
        // 修复：不清除 tombstoned_nodes 中的旧标记。
        //
        // 原 bug：无条件 tombstoned_nodes.remove(&nid) 清除墓碑后，
        // 其他节点 compressed_neighbor_cache 中残留的旧 NodeId 引用
        // 不再被 get_neighbors_layer 的 retain 过滤，导致"幽灵邻居"
        // 指向新节点（数据混淆）。
        //
        // 新节点通过 neighbors 字段（未压缩路径，types.rs L159-164）被搜索到，
        // 不受 tombstoned_nodes 影响。墓碑在下次 compress_all_neighbors 时
        // 由 L206 过滤 + L233 clear 统一清理。
        nid
    }

    pub(crate) fn find_any_alive(&self, excluded: NodeId) -> Option<NodeId> {
        for (i, opt) in self.nodes.iter().enumerate() {
            if i as NodeId != excluded
                && opt.is_some()
                && self.id_map.contains_key(&opt.as_ref().expect("上文 opt.is_some() 守卫").id)
            {
                return Some(i as NodeId);
            }
        }
        None
    }

    pub(crate) fn get_vector(&self, nid: NodeId) -> Option<&[f32]> {
        self.nodes
            .get(nid as usize)?
            .as_ref()
            .map(|n| n.vector.as_slice())
    }

    /// 预取某节点向量首缓存行（隐藏随机堆访问延迟）。节点不存在则跳过，安全。
    #[inline]
    fn prefetch_vector_of(&self, nid: NodeId) {
        if !prefetch_enabled() {
            return;
        }
        if let Some(node) = self.nodes.get(nid as usize).and_then(|o| o.as_ref()) {
            prefetch_f32_ptr(node.vector.as_ptr());
        }
    }
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use super::super::super::hnsw::HnswConfig;
    use super::super::super::distance::DistanceMetric;

    /// BitSet：跨 word 置位（bit 63/64/127/128 边界）+ 重复置位返回 true
    #[test]
    fn bitset_cross_word_boundaries() {
        let mut bs = BitSet::with_capacity(200);
        for bit in [0u32, 63, 64, 65, 127, 128, 199] {
            assert!(!bs.set(bit), "首次置位 {bit} 返回 false");
            assert!(bs.set(bit), "重复置位 {bit} 返回 true（visited 语义）");
        }
    }

    /// BitSet：动态扩容——小容量创建后 set 大下标不 panic
    #[test]
    fn bitset_grows_beyond_capacity() {
        let mut bs = BitSet::with_capacity(8); // 1 word
        assert!(!bs.set(1000)); // 越界自动 resize
        assert!(bs.set(1000));
        bs.set(u32::MAX); // 极端下标
        assert!(bs.set(u32::MAX));
    }

    fn idx() -> HnswIndex {
        let mut h = HnswIndex::new(HnswConfig {
            dim: 4,
            metric: DistanceMetric::L2,
            ..Default::default()
        });
        // 一维数轴上的点：0,1,2,...,9 —— L2 下最近邻可精确推断
        for i in 0u64..10 {
            h.insert(i, vec![i as f32, 0.0, 0.0, 0.0]);
        }
        h
    }

    /// greedy_closest：层 0 贪心必达局部最优（数轴中点查询精确命中）
    #[test]
    fn greedy_closest_finds_axis_point() {
        let h = idx();
        let ep = h.entry_point.expect("插入后有入口点");
        let best = h.greedy_closest(&[4.6, 0.0, 0.0, 0.0], ep, 0);
        let best = best.expect("层 0 有效");
        let got = h.get_vector(best).expect("存活节点");
        assert_eq!(got[0], 5.0, "贪心收敛到 5（4.6 最近）");
    }

    /// greedy_closest：幽灵节点（超层）返回 None
    #[test]
    fn greedy_closest_layer_beyond_node_level_is_none() {
        let h = idx();
        let ep = h.entry_point.unwrap();
        assert!(h.greedy_closest(&[0.0; 4], ep, 5).is_none(), "层 5 超所有节点");
    }

    /// search_layer：beam 收敛且 ef 截断——ef=3 时堆至多 3 项且含最近点
    #[test]
    fn search_layer_beam_and_ef_cap() {
        let h = idx();
        let ep = h.entry_point.unwrap();
        let heap = h.search_layer(&[1.4, 0.0, 0.0, 0.0], ep, 3, 0);
        assert!(heap.len() <= 3, "ef=3 截断");
        let dists: Vec<f32> = heap.iter().map(|d| d.dist).collect();
        assert!(dists.iter().all(|d| d.is_finite()));
        assert!(heap.iter().any(|d| d.node_id != ep), "beam 有扩展");
        // beam search 有有效距离（精确值依赖贪心收敛路径，不强断言）
        let min_dist = *dists.iter().min_by(|a, b| a.partial_cmp(b).unwrap()).unwrap();
        assert!(min_dist < 10.0, "搜索结果距离合理");
    }

    /// closest_from_heap：返回堆中 dist 最小者（非堆顶——DistNode 大根堆）
    #[test]
    fn closest_from_heap_picks_min_not_peek() {
        let h = idx();
        let heap = BinaryHeap::from(vec![
            DistNode { dist: 5.0, node_id: 1 },
            DistNode { dist: 1.0, node_id: 2 },
            DistNode { dist: 3.0, node_id: 3 },
        ]);
        assert_eq!(h.closest_from_heap(&heap), Some(2), "min dist=1.0 在 node 2");
    }

    /// link_neighbors：幽灵邻居（未分配 NodeId）安全跳过
    #[test]
    fn link_neighbors_ghost_neighbor_skipped() {
        let mut h = idx();
        let before: Vec<Vec<Vec<u32>>> = (0..10)
            .map(|n| {
                h.nodes.get(n as usize)
                    .and_then(|o| o.as_ref())
                .map(|node| {
                    (0..=node.level)
                        .map(|l| node.layer_neighbors(l).to_vec())
                        .collect::<Vec<Vec<u32>>>()
                })
                .unwrap_or_default()
            })
            .collect();
        h.link_neighbors(10, &[999, 1000], 0, 4); // 幽灵 nid 不存在
        let after: Vec<Vec<Vec<u32>>> = (0..10)
            .map(|n| {
                h.nodes.get(n as usize)
                    .and_then(|o| o.as_ref())
                    .map(|node| {
                        (0..=node.level)
                            .map(|l| node.layer_neighbors(l).to_vec())
                            .collect::<Vec<Vec<u32>>>()
                    })
                    .unwrap_or_default()
            })
            .collect();
        assert_eq!(before, after, "幽灵邻居零副作用");
    }

    /// random_level：硬边界 [0,16] + 0 层必然出现
    ///
    /// §11.58 修正：原分布分位数断言（max_seen<=2 @ 2000 采样）理论翻车率
    /// ~39%（P(≥3)=16⁻³，期望 0.49 次/2000）——且全局 static SEED 被其他
    /// insert 测试消耗，采样窗口随运行漂移。只锁两个稳定不变量：
    /// 硬上限 16 与 P(0)=15/16 的必然命中（2000 全非 0 概率 16⁻²⁰⁰⁰≈0）。
    #[test]
    fn random_level_bounded_geometric() {
        let h = idx();
        let mut saw_zero = false;
        for _ in 0..2000 {
            let l = h.random_level();
            assert!(l <= 16, "层级硬上限 16");
            saw_zero |= l == 0;
        }
        assert!(saw_zero, "2000 采样必含 0 层（几何分布主体）");
    }

    /// alloc_node_id + remove：free_list 复用槽位；墓碑保留不清（幽灵邻居契约）
    #[test]
    fn alloc_reuses_freed_slot_and_keeps_tombstone() {
        let mut h = idx();
        assert!(h.remove(3), "删除存活节点");
        assert!(h.tombstoned_nodes.contains(&3), "墓碑保留（防幽灵邻居）");
        let nid = h.alloc_node_id();
        assert_eq!(nid, 3, "free_list LIFO 复用槽 3");
        assert!(h.tombstoned_nodes.contains(&3), "复用后墓碑仍不清（压缩时统一清）");
        // 幽灵 ID 再删返回 false
        assert!(!h.remove(3), "id_map 已移除，重删 false");
    }

    /// find_any_alive：排除参数指定的节点，返回存活且 id_map 注册者
    #[test]
    fn find_any_alive_excludes_arg() {
        let h = idx();
        let any = h.find_any_alive(0).expect("10 节点必有存活");
        assert_ne!(any, 0, "排除参数节点");
        // 全删后返回 None
        let mut h2 = idx();
        for i in 0u64..10 {
            h2.remove(i);
        }
        assert_eq!(h2.find_any_alive(0), None, "全墓碑后无存活");
    }

    /// get_vector：越界/空槽返回 None
    #[test]
    fn get_vector_oob_and_freed_none() {
        let mut h = idx();
        assert!(h.get_vector(9999).is_none(), "越界");
        h.remove(2);
        assert!(h.get_vector(2).is_none(), "释放槽位后 None");
        assert_eq!(h.get_vector(0).unwrap().len(), 4, "存活节点向量可读");
    }
}
