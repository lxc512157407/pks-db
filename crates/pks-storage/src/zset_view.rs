//! Z-set 增量物化视图（DBSP 落地）
//!
//! 成熟度: [Full] — Z-set 核心代数 + 积分/微分算子完整实现，已接入 DSQP 查询层
//!
//! 基于 Plan 8 P6.1 DBSP 调研结论实现：
//! - Z-set：带权重集合（权重可负），负权重表示删除行
//! - 五大运算：zero（空）/ add（并集权重相加）/ neg（取反）/ integrate（积分）/ differentiate（微分）
//! - 增量物化视图：ΔV = D(↑Q(I(T)))，线性算子 O(|ΔDB|)
//!
//! 与 observe.rs ChangeBus 的关系：
//! - ChangeBus 负责事件广播（push/pull）
//! - ZSetView 负责增量聚合（维护权重状态，支持高效查询）
//! - dispatch_post.rs 在每次 Insert/Update/Delete 后调用 ZSetView.apply_change

use std::collections::HashMap;

/// Z-set 权重类型（i64 支持负数，表示删除）
pub type Weight = i64;

/// Z-set：键 → 权重的映射
///
/// 数学性质：
/// - zero: 空映射
/// - add:  同键权重相加（权重归零的键自动清理）
/// - neg:  所有权重取反
#[derive(Debug, Clone, Default)]
pub struct ZSet<K: std::hash::Hash + Eq + Clone> {
    inner: HashMap<K, Weight>,
}

impl<K: std::hash::Hash + Eq + Clone> ZSet<K> {
    /// 创建空 Z-set（zero 运算）
    ///
    /// 注：命名为 zero() 以对齐 DBSP 数学符号，而非 Default::default()。
    #[allow(clippy::should_implement_trait)]
    pub fn zero() -> Self {
        Self {
            inner: HashMap::new(),
        }
    }

    /// 从迭代器创建 Z-set（每个元素权重为 1）
    #[allow(clippy::should_implement_trait)]
    pub fn from_iter<I: IntoIterator<Item = K>>(iter: I) -> Self {
        let mut z = Self::zero();
        for k in iter {
            z.add_weight(k, 1);
        }
        z
    }

    /// 单元素 Z-set（权重 1）
    pub fn singleton(key: K) -> Self {
        let mut z = Self::zero();
        z.inner.insert(key, 1);
        z
    }

    /// 增加指定键的权重（权重归零时自动移除键，保持规范形式）
    ///
    /// --- 审计备注（🔴-5 zset_view i64 溢出） ---
    /// 使用 wrapping_add 而非 saturating_add，确保 a + (-a) = 0 对所有权重成立。
    /// saturating_add(i64::MIN, i64::MAX) = -1 ≠ 0，破坏 Z-set 数学性质。
    /// wrapping_add 在溢出时模 2^64  wrapping，保证 0 + 0 = 0 不变量。
    pub fn add_weight(&mut self, key: K, delta: Weight) {
        match self.inner.get_mut(&key) {
            Some(w) => {
                *w = w.wrapping_add(delta);
                if *w == 0 {
                    self.inner.remove(&key);
                }
            }
            None => {
                if delta != 0 {
                    self.inner.insert(key, delta);
                }
            }
        }
    }

    /// Z-set 加法（add 运算）：同键权重相加
    ///
    /// 返回新 Z-set，不修改 self 和 other
    pub fn add(&self, other: &Self) -> Self {
        let mut result = self.clone();
        for (k, &w) in &other.inner {
            result.add_weight(k.clone(), w);
        }
        result
    }

    /// Z-set 取反（neg 运算）：所有权重取反
    ///
    /// --- 审计备注（🔴-5 zset_view i64 溢出） ---
    /// 使用 wrapping_neg 而非 saturating_neg，确保 a + (-a) = 0 对所有权重成立。
    /// saturating_neg(i64::MIN) = i64::MAX，导致 MIN + MAX = -1 ≠ 0。
    /// wrapping_neg 在 i64::MIN 时 wrapping 为 i64::MIN，保证 MIN + (-MIN) = 0。
    pub fn neg(&self) -> Self {
        Self {
            inner: self
                .inner
                .iter()
                .map(|(k, &w)| (k.clone(), w.wrapping_neg()))
                .collect(),
        }
    }

    /// Z-set 减法：self - other = self + (-other)
    pub fn sub(&self, other: &Self) -> Self {
        self.add(&other.neg())
    }

    /// 获取键的权重（不存在返回 0）
    pub fn weight(&self, key: &K) -> Weight {
        self.inner.get(key).copied().unwrap_or(0)
    }

    /// Z-set 是否为空（zero）
    pub fn is_zero(&self) -> bool {
        self.inner.is_empty()
    }

    /// 键数量（规范形式下等于非零权重键数量）
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// 是否为空（与 is_zero 等价，但满足 clippy::len_without_is_empty）
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// 遍历所有 (key, weight) 对
    pub fn iter(&self) -> impl Iterator<Item = (&K, &Weight)> {
        self.inner.iter()
    }

    /// 仅保留正权重键（投影为标准 multiset）
    pub fn positive_keys(&self) -> Vec<&K> {
        self.inner
            .iter()
            .filter(|&(_, &w)| w > 0)
            .map(|(k, _)| k)
            .collect()
    }

    /// DBSP 积分算子（integrate）：I(T) = I(T) + Δ
    ///
    /// 将增量 Δ 累加到当前状态，等价于 add 但使用 DBSP 积分术语。
    pub fn integrate(&self, delta: &Self) -> Self {
        self.add(delta)
    }

    /// DBSP 微分算子（differentiate）：Δ = self - other
    ///
    /// 计算两个状态之间的增量差，等价于 sub 但使用 DBSP 微分术语。
    pub fn differentiate(&self, other: &Self) -> Self {
        self.sub(other)
    }
}

// =============================================================================
// 增量物化视图（DBSP 落地）
// =============================================================================

/// 行键类型（用 Vec<u8> 表示原始 key，与 ChangeEvent.key 对齐）
pub type RowKey = Vec<u8>;

/// 增量物化视图：维护 Z-set 状态，支持增量更新和查询
///
/// DBSP 模型：
/// - 事务流 T（ChangeOp 序列）经积分得 Z-set 状态
/// - 查询 Q 作用于 Z-set 状态，返回结果
/// - 增量更新：每次 apply_change 只做 O(1) 权重调整
pub struct ZSetView {
    /// 每个表维护一个 Z-set（表名 → Z-set）
    tables: HashMap<String, ZSet<RowKey>>,
}

impl ZSetView {
    /// 创建空视图
    pub fn new() -> Self {
        Self {
            tables: HashMap::new(),
        }
    }

    /// 应用一次变更（对应 ChangeBus.notify 的一次调用）
    ///
    /// Insert → +1 权重
    /// Delete → -1 权重
    /// Update → 先 -1 再 +1（语义上等价于删除旧值插入新值）
    pub fn apply_change(&mut self, table: &str, key: &[u8], op: crate::observe::ChangeOp) {
        let zset = self.tables.entry(table.to_string()).or_default();
        match op {
            crate::observe::ChangeOp::Insert => {
                zset.add_weight(key.to_vec(), 1);
            }
            crate::observe::ChangeOp::Delete => {
                zset.add_weight(key.to_vec(), -1);
            }
            crate::observe::ChangeOp::Update => {
                // Update = Delete + Insert（key 相同时净权重不变，但触发状态更新）
                zset.add_weight(key.to_vec(), -1);
                zset.add_weight(key.to_vec(), 1);
            }
        }
    }

    /// 批量应用变更流（DBSP 积分运算 I）
    pub fn apply_changes<'a, I>(&mut self, table: &str, changes: I)
    where
        I: IntoIterator<Item = (&'a [u8], crate::observe::ChangeOp)>,
    {
        for (key, op) in changes {
            self.apply_change(table, key, op);
        }
    }

    /// 获取表的 Z-set 快照（返回 clone，调用方可安全操作）
    pub fn snapshot(&self, table: &str) -> ZSet<RowKey> {
        self.tables.get(table).cloned().unwrap_or_else(ZSet::zero)
    }

    /// 查询表中某个 key 是否"存在"（权重 > 0）
    pub fn contains(&self, table: &str, key: &[u8]) -> bool {
        self.tables
            .get(table)
            .map(|z| z.weight(&key.to_vec()) > 0)
            .unwrap_or(false)
    }

    /// 表中不同 key 的数量（规范形式下的 Z-set 大小）
    pub fn cardinality(&self, table: &str) -> usize {
        self.tables.get(table).map(|z| z.len()).unwrap_or(0)
    }

    /// 计算两个视图的差异（DBSP 微分运算 D 的变体）
    ///
    /// 返回 self - other 的 Z-set（正权重为新增，负权重为删除）
    pub fn diff(&self, other: &Self) -> HashMap<String, ZSet<RowKey>> {
        let mut result = HashMap::new();
        let all_tables: std::collections::HashSet<&String> =
            self.tables.keys().chain(other.tables.keys()).collect();
        for table in all_tables {
            let s = self.tables.get(table).cloned().unwrap_or_else(ZSet::zero);
            let o = other.tables.get(table).cloned().unwrap_or_else(ZSet::zero);
            let d = s.sub(&o);
            if !d.is_zero() {
                result.insert(table.clone(), d);
            }
        }
        result
    }
}

impl Default for ZSetView {
    fn default() -> Self {
        Self::new()
    }
}


// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod zset_view_tests {
    use super::*;

    #[test]
    fn zset_zero_empty() {
        let z: ZSet<i32> = ZSet::zero();
        assert!(z.is_zero());
        assert!(z.is_empty());
    }

    #[test]
    fn zset_from_iter() {
        let z = ZSet::from_iter(vec![1, 2, 3]);
        assert_eq!(z.len(), 3);
        assert!(z.weight(&1) > 0);
    }

    #[test]
    fn zset_singleton() {
        let z = ZSet::singleton(42);
        assert_eq!(z.weight(&42), 1);
    }

    #[test]
    fn zset_add_weight_accumulates() {
        let mut z = ZSet::zero();
        z.add_weight(1, 5);
        assert_eq!(z.weight(&1), 5);
        z.add_weight(1, -3);
        assert_eq!(z.weight(&1), 2);
    }

    #[test]
    fn zset_add_weight_removes_zero() {
        let mut z = ZSet::zero();
        z.add_weight(1, 1);
        assert!(z.len() == 1);
        z.add_weight(1, -1);
        assert!(z.is_zero());
    }

    #[test]
    fn zset_neg() {
        let z = ZSet::from_iter(vec![1, 2]);
        let neg = z.neg();
        assert_eq!(neg.weight(&1), -1);
    }

    #[test]
    fn zset_sub() {
        let a = ZSet::from_iter(vec![1, 2]);
        let b = ZSet::singleton(1);
        let diff = a.sub(&b);
        assert_eq!(diff.weight(&1), 0);
        assert_eq!(diff.weight(&2), 1);
    }

    #[test]
    fn zset_positive_keys() {
        let mut z = ZSet::zero();
        z.add_weight(1, 1);
        z.add_weight(2, -1);
        z.add_weight(3, 2);
        let pos = z.positive_keys();
        assert!(pos.contains(&&1));
        assert!(pos.contains(&&3));
    }

    #[test]
    fn zset_integrate_equals_add() {
        let base = ZSet::from_iter(vec![1, 2]);
        let delta = ZSet::singleton(3);
        let integrated = base.integrate(&delta);
        assert_eq!(integrated.len(), 3);
    }

    #[test]
    fn zset_view_new_empty() {
        let view = ZSetView::new();
        assert_eq!(view.cardinality("t"), 0);
    }

    #[test]
    fn zset_view_apply_change_insert_delete() {
        let mut view = ZSetView::new();
        view.apply_change("t", b"k1", crate::observe::ChangeOp::Insert);
        assert!(view.contains("t", b"k1"));
        view.apply_change("t", b"k1", crate::observe::ChangeOp::Delete);
        assert!(!view.contains("t", b"k1"));
    }

    #[test]
    fn zset_view_snapshot() {
        let mut view = ZSetView::new();
        view.apply_change("t", b"k1", crate::observe::ChangeOp::Insert);
        let snap = view.snapshot("t");
        assert!(!snap.is_zero());
    }
}
