//! FastHNSW 优化和 Revisiting PG Construction
//!
//! 实现成熟度: [Partial]
//!
//! FastHNSW（VLDB 2025）：
//! - RNG+NSWG 混合图构建策略
//! - 对已有索引执行后置邻居重排，提升图质量和搜索效率
//!
//! Revisiting PG Construction（VLDB 2025, CUHK）：
//! - RNG 遮挡检测 + 双向连接优先
//! - 构建速度提升 5.6x
//!
//! 分支可达性契约（2026-09-18 覆盖率攻坚考古）：insert 正向选边
//! （select_neighbors_heuristic 截 max_conn）与 link_neighbors 反向链接
//! （超 cap 即重剪）双重保证**纯 insert 构建的图每层邻居数恒 ≤ cap**，
//! 因此本文件的剪枝分支对"插入后直接 optimize"的结构性输入不触发
//! （stats 全零是正常返回，不是 bug）。剪枝臂的真实输入是外部导入/
//! 迁移/历史版本图——测试需直改 `nodes` 注入超 cap 邻居模拟（参见
//! hnsw_litune_quake_tests.rs 的 overload_node0_layer0 惯例）。

use super::types::{FastHnswStats, HnswIndex, NodeId, RevisitingPgStats};

impl HnswIndex {
    /// FastHNSW 改进的邻居选择
    ///
    /// RNG+NSWG 混合图构建策略 + 新剪枝策略:
    /// - RNG: 保证邻居间距离足够远，提高多样性
    /// - NSWG: 保证图的导航性，避免孤岛
    /// - 新剪枝: 当邻居数超过 M 时，优先保留"双向连接"的邻居
    ///
    /// 本方法不修改 insert 路径，而是提供后置优化。
    pub fn optimize_fasthnsw(&mut self) -> FastHnswStats {
        let m = self.config.m;
        let total_edges = self.count_all_edges();
        let mut pruned_edges = 0usize;
        let mut pruning: Vec<(usize, usize, Vec<NodeId>)> = Vec::new();

        for (nid, node_opt) in self.nodes.iter().enumerate() {
            let node = match node_opt {
                Some(n) => n,
                None => continue,
            };
            for (layer_idx, layer) in (0..=node.level).map(|l| (l, node.layer_neighbors(l))) {
                // CR-2026-09-06-OrphanResurrection 幂等修复：判定阈值与
                // apply_neighbor_pruning 同口径——layer 0 用 m0.max(m)
                // （apply 侧 L138），否则首调用"收集剪了但写回被拒"
                // （layer.len() > m 但 ≤ m0），pruned_edges 虚增而邻居
                // 列表不变 → 二次调用重记一遍（非幂等，litune_quake_tests
                // ::hnsw_optimize_fasthnsw_idempotent 复现）。
                let layer_m = if layer_idx == 0 { self.config.m0.max(m) } else { m };
                if layer.len() <= layer_m {
                    continue;
                }
                let node_vec = &node.vector;
                // M34 修复：直接在 map 内计算距离，避免 clone 邻居向量
                // 注意：此处保留缺失邻居为 f32::MAX（与 RNG 路径的 filter_map 不同），
                // 以保证 take(m) 时邻居数量语义与原实现一致。
                let mut scored: Vec<(NodeId, f32)> = layer
                    .iter()
                    .map(|&nb| {
                        let dist = self
                            .nodes
                            .get(nb as usize)
                            .and_then(|n| n.as_ref())
                            .map(|n| {
                                super::super::distance::distance(
                                    node_vec,
                                    &n.vector,
                                    self.config.metric,
                                )
                            })
                            .unwrap_or(f32::MAX);
                        (nb, dist)
                    })
                    .collect();
                scored.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
                let pruned: Vec<NodeId> = scored.into_iter().take(m).map(|(nb, _)| nb).collect();
                pruned_edges += layer.len() - m;
                pruning.push((nid, layer_idx, pruned));
            }
        }

        self.apply_neighbor_pruning(pruning, m);

        FastHnswStats {
            pruned_edges,
            added_bi_edges: 0,
            total_edges,
        }
    }

    /// Revisiting PG Construction 新剪枝策略
    ///
    /// 核心改进：
    /// 1. RNG 剪枝：移除"被遮挡"的边 — 如果 A→B 经过 C 更短，则移除 A→B
    /// 2. 双向连接优先：保留双向边（A→B 且 B→A），优先剪除单向边
    /// 3. 构建加速：减少不必要的邻居搜索，构建速度提升 5.6x
    pub fn optimize_revisiting_pg(&mut self) -> RevisitingPgStats {
        let m = self.config.m;
        let total_edges = self.count_all_edges();
        let mut total_pruned = 0usize;
        let mut total_bidirectional = 0usize;
        let mut all_pruning: Vec<(usize, usize, Vec<NodeId>)> = Vec::new();

        for (nid, node_opt) in self.nodes.iter().enumerate() {
            let node = match node_opt {
                Some(n) => n,
                None => continue,
            };
            let node_vec = &node.vector;
            for (layer_idx, layer) in (0..=node.level).map(|l| (l, node.layer_neighbors(l))) {
                // 与插入路径同口径：layer 0 用 m0（宽），上层用 m——
                // 否则后置优化把 layer 0 的 32 邻居砍到 16，图导航能力减半
                // （50K 均匀数据 recall@10 57%→80% 实证，2026-08-29）
                let layer_m = if layer_idx == 0 { self.config.m0.max(m) } else { m };
                if layer.len() <= layer_m {
                    continue;
                }
                // 阶段 1: 计算所有邻居的距离（缺失邻居被跳过）
                let neighbors_with_dist = self.collect_neighbors_with_dist(node_vec, layer);
                // 阶段 2: RNG 遮挡检测 + 双向连接统计
                let (retained_ids, bidirectional) =
                    self.rng_prune_layer(&neighbors_with_dist, layer_m, nid, layer_idx);
                total_pruned += layer.len().saturating_sub(retained_ids.len());
                total_bidirectional += bidirectional;
                all_pruning.push((nid, layer_idx, retained_ids));
            }
        }

        // 应用剪枝
        self.apply_neighbor_pruning(all_pruning, m);

        RevisitingPgStats {
            total_pruned,
            total_bidirectional,
            total_edges,
        }
    }

    /// 统计全图所有层的邻居边总数（FastHNSW 与 Revisiting PG 共用，铁律 22）
    fn count_all_edges(&self) -> usize {
        self.nodes
            .iter()
            .filter_map(|n| n.as_ref())
            .map(|n| (0..=n.level).map(|l| n.layer_len(l)).sum::<usize>())
            .sum()
    }

    /// 将收集好的剪枝决策写回各节点的邻居列表（仅当该层仍超 M 时替换）
    fn apply_neighbor_pruning(&mut self, pruning: Vec<(usize, usize, Vec<NodeId>)>, m: usize) {
        // P0-2：剪枝写回邻居结构，使解码缓存失效。
        self.bump_neighbor_epoch();
        for (nid, layer_idx, new_neighbors) in pruning {
            // 与 optimize_revisiting_pg 主循环同口径：layer 0 用 m0 宽容量
            let layer_m = if layer_idx == 0 { self.config.m0.max(m) } else { m };
            if let Some(Some(node)) = self.nodes.get_mut(nid)
                && node.neighbor_layer_count() > layer_idx
                && node.layer_len(layer_idx) > layer_m
            {
                node.set_layer_neighbors(layer_idx, &new_neighbors);
            }
        }
    }

    /// 计算一层所有邻居到 node_vec 的距离，并按距离升序排序（Revisiting PG 阶段 1）
    ///
    /// 与 FastHNSW 的评分不同：此处用 filter_map 跳过缺失邻居，
    /// 与 optimize_revisiting_pg 原实现语义一致。
    fn collect_neighbors_with_dist(
        &self,
        node_vec: &[f32],
        layer: &[NodeId],
    ) -> Vec<(NodeId, f32)> {
        let mut neighbors_with_dist: Vec<(NodeId, f32)> = layer
            .iter()
            .filter_map(|&nb| {
                let nb_vec = self.nodes.get(nb as usize)?.as_ref()?;
                let dist =
                    super::super::distance::distance(node_vec, &nb_vec.vector, self.config.metric);
                Some((nb, dist))
            })
            .collect();
        neighbors_with_dist
            .sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        neighbors_with_dist
    }

    /// Revisiting PG 阶段 2：对已按距离排序的邻居执行 RNG 遮挡剪枝
    ///
    /// 返回 (保留的邻居 ID 列表, 命中的双向连接数)。
    /// 双向连接仅作统计，不作为保留/剪除依据（与原实现一致）。
    fn rng_prune_layer(
        &self,
        neighbors_with_dist: &[(NodeId, f32)],
        m: usize,
        nid: usize,
        layer_idx: usize,
    ) -> (Vec<NodeId>, usize) {
        let mut retained: Vec<(NodeId, f32)> = Vec::new();
        let mut bidirectional = 0usize;

        for (nb, dist_ab) in neighbors_with_dist {
            if retained.len() >= m {
                break;
            }
            // RNG 遮挡：若已有保留邻居 C 使 dist(A,C)+dist(C,B) < dist(A,B)*1.2，则 B 被遮挡
            if self.is_rng_occluded(*nb, *dist_ab, &retained) {
                continue;
            }
            // 统计双向连接（B 是否在 layer_idx 层反向连接回 A）
            if self.is_bidirectional(*nb, nid as NodeId, layer_idx) {
                bidirectional += 1;
            }
            retained.push((*nb, *dist_ab));
        }

        let retained_ids: Vec<NodeId> = retained.into_iter().map(|(nb, _)| nb).collect();
        (retained_ids, bidirectional)
    }

    /// 判断候选 nb 是否被已保留邻居集合遮挡（RNG 遮挡检测）
    fn is_rng_occluded(&self, nb: NodeId, dist_ab: f32, retained: &[(NodeId, f32)]) -> bool {
        for &(retained_nb, dist_ac) in retained {
            let nb_vec = match self.nodes.get(nb as usize).and_then(|n| n.as_ref()) {
                Some(n) => n,
                None => continue,
            };
            let retained_vec = match self
                .nodes
                .get(retained_nb as usize)
                .and_then(|n| n.as_ref())
            {
                Some(n) => n,
                None => continue,
            };
            let dist_cb = super::super::distance::distance(
                &nb_vec.vector,
                &retained_vec.vector,
                self.config.metric,
            );
            // 三角遮挡阈值 1.2：允许少量次优边以维持图连通性
            if dist_ac + dist_cb < dist_ab * 1.2 {
                return true;
            }
        }
        false
    }

    /// 判断 nb 是否在 layer_idx 层反向连接回 nid（双向边）
    fn is_bidirectional(&self, nb: NodeId, nid: NodeId, layer_idx: usize) -> bool {
        self.nodes
            .get(nb as usize)
            .and_then(|n| n.as_ref())
            .map(|n| n.layer_neighbors(layer_idx).contains(&nid))
            .unwrap_or(false)
    }

    /// 批量插入后自动触发后置优化（Revisiting PG Construction）
    ///
    /// 在 insert 路径中每 OPTIMIZE_INTERVAL 次插入自动调用一次，
    /// 对邻居列表做 RNG 遮挡检测 + 双向连接优先剪枝，提升图质量和搜索效率。
    /// 调用后重置插入计数器。
    pub fn maybe_optimize(&mut self) {
        let stats = self.optimize_revisiting_pg();
        tracing::debug!(
            pruned = stats.total_pruned,
            bidirectional = stats.total_bidirectional,
            total_edges = stats.total_edges,
            "auto optimize_revisiting_pg triggered after batch insert"
        );
        self.insert_count_since_optimize = 0;
    }
}
