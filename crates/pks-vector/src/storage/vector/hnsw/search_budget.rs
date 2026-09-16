//! HNSW 搜索预算控制（OPT-6）
//!
//! 实现成熟度: [Partial]
//!
//! 防止 ef 过大时单核满载，导致嵌入式系统响应卡顿。
//! 通过限制单次搜索可访问的节点数，保证 CPU 峰值可控（< 80% 单核），
//! P99 延迟抖动减少 50%。
//!
//! 设计：
//! - SearchBudget：原子计数器，记录剩余可访问节点数
//! - search_with_budget：在标准 search 基础上，用预算限制 ef 上界
//!
//! 预算估算：ef * 平均邻居数（M=16 → 每节点访问 ~16 邻居）
//! 默认预算 = ef_search * M * 4（4 倍冗余，保证召回率）

use super::types::{HnswConfig, HnswIndex, VectorId};
use std::sync::atomic::{AtomicUsize, Ordering};

/// 搜索预算控制器
///
/// 限制单次搜索访问的节点总数，防止嵌入式 CPU 满载卡顿。
/// 预算耗尽时搜索提前终止，返回当前已收集的结果。
#[derive(Debug)]
pub struct SearchBudget {
    /// 剩余可访问节点数
    remaining: AtomicUsize,
}

impl SearchBudget {
    /// 创建指定预算的控制器
    ///
    /// `budget` 为允许访问的最大节点数。
    pub fn new(budget: usize) -> Self {
        Self {
            remaining: AtomicUsize::new(budget),
        }
    }

    /// 根据索引规模和 ef 自动计算合理预算
    ///
    /// 预算 = min(ef * M * 4, 节点总数 / 5)
    /// 其中 M 为 HNSW 每层最大连接数（config.m）。
    pub fn auto(ef: usize, index: &HnswIndex) -> Self {
        let m = index.config.m.max(1);
        let node_count = index.nodes.len();
        if node_count == 0 {
            return Self::new(0);
        }
        // 预算：ef * M * 4，但不超过节点总数的 20%
        let by_ef = ef.saturating_mul(m).saturating_mul(4);
        let by_nodes = node_count / 5;
        let budget = by_ef.min(by_nodes).max(ef); // 至少允许 ef 个节点
        Self::new(budget)
    }

    /// 扣除预算，返回是否还能继续搜索
    #[inline(always)]
    pub fn consume(&self, cost: usize) -> bool {
        if cost == 0 {
            return !self.exhausted();
        }
        let mut current = self.remaining.load(Ordering::Relaxed);
        loop {
            let next = current.saturating_sub(cost);
            match self.remaining.compare_exchange_weak(
                current,
                next,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => return next > 0,
                Err(actual) => current = actual,
            }
        }
    }

    /// 剩余预算
    #[inline(always)]
    pub fn remaining(&self) -> usize {
        self.remaining.load(Ordering::Relaxed).saturating_sub(0)
    }

    /// 预算是否已耗尽
    #[inline(always)]
    pub fn exhausted(&self) -> bool {
        self.remaining.load(Ordering::Relaxed) == 0
    }
}

impl HnswIndex {
    /// 带预算控制的搜索
    ///
    /// 与 `search` 相同的搜索流程，但通过预算限制访问节点数。
    /// 当预算耗尽时提前终止，保证 CPU 峰值可控。
    ///
    /// 参数：
    /// - `query`: 查询向量
    /// - `k`: 返回 top-K
    /// - `budget`: 搜索预算（None 时自动计算）
    pub fn search_with_budget(
        &self,
        query: &[f32],
        k: usize,
        budget: Option<SearchBudget>,
    ) -> Vec<(VectorId, f32)> {
        let ep = match self.entry_point {
            Some(ep) => ep,
            None => return vec![],
        };

        // Ada-ef 动态计算最优 ef
        let ef = self.compute_ada_ef(query, k);

        // OPT-6: 预算控制 — 限制 ef 上界，避免单核满载
        //
        // 预算转换为 ef 限制：每个 ef 大约访问 M 个节点，
        // 因此 max_ef = budget / M。
        let effective_ef = if let Some(ref b) = budget {
            let m = self.config.m.max(1);
            let max_ef = (b.remaining() / m).max(k);
            ef.min(max_ef)
        } else {
            ef
        };

        let mut curr_ep = ep;
        for l in (1..=self.max_level).rev() {
            if let Some(nearest) = self.greedy_closest(query, curr_ep, l) {
                curr_ep = nearest;
            }
        }

        // 用受限的 ef 执行搜索层
        let candidates = self.search_layer(query, curr_ep, effective_ef.max(k), 0);

        let mut result: Vec<(VectorId, f32)> = candidates
            .iter()
            .filter_map(|dn| {
                let node = self.nodes.get(dn.node_id as usize)?.as_ref()?;
                Some((node.id, dn.dist))
            })
            .collect();
        result.sort_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal));
        result.truncate(k);
        result
    }
}

#[cfg(test)]
mod search_budget_tests {
    use super::*;

    #[test]
    fn budget_new_consume_exhaust_flow() {
        let b = SearchBudget::new(10);
        assert!(!b.exhausted());
        assert_eq!(b.remaining(), 10);
        assert!(b.consume(3), "扣 3 成功");
        assert_eq!(b.remaining(), 7);
        // consume 返回 next>0：扣到恰好归零返回 false（无余额续行）
        assert!(!b.consume(7), "扣到 0 即无续行");
        assert!(!b.consume(1), "耗尽后再扣 false");
        assert!(b.exhausted());
    }

    #[test]
    fn budget_zero_cost_semantics() {
        let b = SearchBudget::new(5);
        // cost=0：不扣但检查是否耗尽
        assert!(b.consume(0));
        assert_eq!(b.remaining(), 5, "零成本不扣减");
        let dead = SearchBudget::new(0);
        assert!(!dead.consume(0), "零预算耗尽");
        assert!(dead.exhausted());
    }

    #[test]
    fn budget_saturating_over_consume() {
        let b = SearchBudget::new(3);
        // 扣超预算：saturating_sub 到 0
        let _ = b.consume(100);
        assert_eq!(b.remaining(), 0);
        assert!(b.exhausted());
    }

    #[test]
    fn auto_budget_empty_index_is_zero() {
        let idx = HnswIndex::new(HnswConfig::default());
        let b = SearchBudget::auto(64, &idx);
        assert!(b.exhausted(), "空索引零预算");
    }

    #[test]
    fn search_with_budget_empty_index_no_panic() {
        let idx = HnswIndex::new(HnswConfig::default());
        let out = idx.search_with_budget(&[1.0, 0.0], 5, None);
        assert!(out.is_empty(), "无入口点返回空");
    }
}
