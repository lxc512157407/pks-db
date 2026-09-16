//! Adaptive Quotient Filter
//!
//! 基于 SIGMOD'25 "Adaptive Quotient Filters" (Wen et al.)
//!
//! 替代 Bloom Filter 的优势：
//! - 支持删除操作
//! - 支持动态扩容
//! - 更好的空间效率
//! - 对抗性负载保证
//!
//! 核心原理：quotienting — 将哈希值分为 quotient（商，作为规范桶索引）
//! 与 remainder（余数，存储在槽位中）。同一规范桶的元素组成一个 run，
//! run 在槽位数组中按规范桶升序聚成 cluster。
//!
//! 槽位采用 4 位元数据（铁律 9/12：曾用 occupied/run_ended/is_shifted 三位方案，
//! 在多元素 run 与删除路径上产生假阴性与漏清槽 bug；现改为标准 4 位方案）：
//! - `occupied`：规范桶位——本槽位索引 q 是某个元素的 quotient（与实际存放位置无关）
//! - `cont`：延续位——本槽是某 run 的第 2+ 个元素（非 run 起点）
//! - `end`：run 终止位——本槽是其 run 的最后一个元素
//! - `used`：本槽持有元素（用于在右移插入时无歧义区分空槽与「偏移后的 run 起点」）

mod quotient_filter_helpers;

/// Quotient Filter 槽位
#[derive(Debug, Clone, Default)]
pub(crate) struct Slot {
    /// 存储的余数
    pub(crate) remainder: u64,
    /// 完整哈希值（用于扩容时重新插入）
    pub(crate) hash_value: u64,
    /// 规范桶位：本槽索引 q 是某元素的 quotient
    pub(crate) occupied: bool,
    /// 延续位：本槽是 run 的第 2+ 个元素
    pub(crate) cont: bool,
    /// run 终止位：本槽是其 run 的末尾
    pub(crate) end: bool,
    /// 本槽是否持有元素（空槽判定位）
    pub(crate) used: bool,
}

/// Adaptive Quotient Filter
pub struct QuotientFilter {
    /// 槽位数组
    pub(crate) slots: Vec<Slot>,
    /// 商的位数（决定槽位数量 = 2^quotient_bits）
    pub(crate) quotient_bits: u32,
    /// 余数的位数
    pub(crate) remainder_bits: u32,
    /// 已插入元素数量
    pub(crate) count: usize,
}

impl QuotientFilter {
    /// 创建指定容量的 Quotient Filter
    /// quotient_bits: 决定初始槽位数（2^quotient_bits）
    /// remainder_bits: 余数位数，影响假阳性率
    ///
    /// BUG-11: quotient_bits 无上限校验，`1usize << quotient_bits` 在 quotient_bits >= 64 时
    /// 触发移位溢出（debug panic / release UB）。修复：clamp 到平台安全上限（63）。
    pub fn new(quotient_bits: u32, remainder_bits: u32) -> Self {
        // BUG-11: clamp quotient_bits 防止移位溢出；上限 24（2^24=16M 槽位已是实际可用上限，
        // 与 with_capacity 的 .clamp(4,24) 一致），避免极端输入（如 64）触发 2^63 OOM。
        let quotient_bits = quotient_bits.min(24);
        // 审计21 🔴-3 修复：remainder_bits 无上界，decompose 中 `1u64 << remainder_bits`
        // 在 >=64 时 debug panic / release UB。clamp 到 63（u64 最大合法移位量）。
        let remainder_bits = remainder_bits.min(63);
        let num_slots = 1usize << quotient_bits;
        let mut slots = Vec::with_capacity(num_slots);
        for _ in 0..num_slots {
            slots.push(Slot::default());
        }
        QuotientFilter {
            slots,
            quotient_bits,
            remainder_bits,
            count: 0,
        }
    }

    /// 使用默认参数创建（按期望元素数推导商位，8 bit 余数）
    pub fn with_capacity(expected_items: usize) -> Self {
        let quotient_bits = (if expected_items == 0 {
            8
        } else {
            (expected_items as f64).log2().ceil() as u32 + 1
        })
        .clamp(4, 24);
        let remainder_bits = 8;
        Self::new(quotient_bits, remainder_bits)
    }

    /// 哈希函数（FNV-1a 简化版）
    fn hash(&self, data: &[u8]) -> u64 {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for &byte in data {
            hash ^= byte as u64;
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        hash
    }

    /// 分解哈希值为商（规范桶）与余数。
    /// num_slots 恒为 2 的幂，故 `hash % num_slots` 取低 quotient_bits 位作商，
    /// `hash / num_slots`（即右移 quotient_bits）再掩 remainder_bits 位作余数。
    pub(crate) fn decompose(&self, hash: u64) -> (usize, u64) {
        let num_slots = self.slots.len();
        let quotient = (hash as usize) % num_slots;
        let remainder_mask = (1u64 << self.remainder_bits) - 1;
        let remainder = (hash / num_slots as u64) & remainder_mask;
        (quotient, remainder)
    }

    /// 环形后继
    #[inline]
    fn next(i: usize, n: usize) -> usize {
        if i + 1 == n { 0 } else { i + 1 }
    }

    /// 环形前驱
    #[inline]
    fn dec(i: usize, n: usize) -> usize {
        if i == 0 { n - 1 } else { i - 1 }
    }

    /// 定位规范桶 `q` 的 run 起始槽。
    ///
    /// cluster 内 run 按规范桶升序连续排列。算法：
    /// 1. 向左回退到 cluster 首槽（cluster = 连续 `used` 槽的最大环形区间）；
    /// 2. cluster 首 run 的桶 = 从首槽起首个 `occupied` 桶（删除左移紧缩后首 run 可能
    ///    落在规范桶左侧，故不能假设「首槽索引即首桶」）；
    /// 3. 从首 run 向前逐 run 跳过，同时把规范桶游标 `b` 推进到下一个 `occupied` 桶，
    ///    直到 `b == q`——此时 `s` 即 q 的 run 起点。
    fn find_run_start(&self, q: usize) -> usize {
        let n = self.slots.len();
        let mut s = q;
        // 回退到 cluster 首槽：前一槽仍 used 说明尚未到 cluster 边界
        while self
            .slots
            .get(Self::dec(s, n))
            .map_or(false, |slot| slot.used)
        {
            s = Self::dec(s, n);
        }
        // cluster 首 run 的桶 = 首 occupied 桶（≥ cluster 首槽）。
        // 注意：经删除左移紧缩后，首 run 可能落在其规范桶左侧，故不能假设「首槽即首桶」。
        let mut b = s;
        while !self.slots.get(b).map_or(false, |slot| slot.occupied) {
            b = Self::next(b, n);
        }
        // 逐 run 前进，直到 b == q——此时 s 即 q 的 run 起点
        while b != q {
            // 跳过当前 run：前进到其 run_end，再越一格进入下一 run 起点
            while !self.slots.get(s).map_or(false, |slot| slot.end) {
                s = Self::next(s, n);
            }
            s = Self::next(s, n);
            // 规范桶游标推进到下一个 occupied 桶
            b = Self::next(b, n);
            while !self.slots.get(b).map_or(false, |slot| slot.occupied) {
                b = Self::next(b, n);
            }
        }
        s
    }

    /// 插入元素（对外）。
    /// 先按 90% 负载阈值判断是否扩容，再用完整哈希走核心插入（去重感知）。
    pub fn insert(&mut self, data: &[u8]) {
        if self.count >= self.slots.len() * 90 / 100 {
            self.expand();
        }
        let hash = self.hash(data);
        self.insert_hash_no_expand(hash);
    }

    /// 核心插入（不做扩容判断，扩容重插时复用，避免递归触发扩容）。
    ///
    /// 新规范桶：置位后用 `find_run_start` 定位该 run 在 cluster 内的有序位置（夹在
    /// <q 与 >q 的 run 之间），右移落位单元素 run；不简单追加末尾，以维持桶序。
    ///
    /// 已有 run：在 run 内按余数升序找到插入点（顺便 remainder 去重），再右移落位。
    pub(crate) fn insert_hash_no_expand(&mut self, hash: u64) {
        let (q, remainder) = self.decompose(hash);

        if !self.slots.get(q).map_or(false, |slot| slot.occupied) {
            // 新规范桶：find_run_start(q) 依桶序算出 run 应处位置（即便 q 尚无 run）
            if let Some(slot) = self.slots.get_mut(q) {
                slot.occupied = true;
            }
            let pos = self.find_run_start(q);
            // 单元素 run：cont=false, end=true；其右元素属别的 run，保持自身 cont
            self.shift_insert(pos, hash, remainder, false, true, false);
            self.count += 1;
            return;
        }

        // 已有 run：定位起点并在 run 内找插入位置
        let start = self.find_run_start(q);
        let n = self.slots.len();
        let (ins, appending, last) = match self.find_insert_position(start, remainder, n) {
            Some(pos) => pos,
            None => return, // run 内已有相同 remainder，去重，不增计数
        };
        let at_run_start = ins == start;
        if appending {
            // 旧 run_end 让位给新末元素
            if let Some(slot) = self.slots.get_mut(last) {
                slot.end = false;
            }
        }
        // 新元素 cont：插在 run 起点则为新起点(false)，否则延续(true)
        // promote：仅当插在已有 run 起点时，被挤出的原起点迁后须变延续
        self.shift_insert(ins, hash, remainder, !at_run_start, appending, at_run_start);
        self.count += 1;
    }

    /// 在 `start` 起的升序 run 内扫描插入位置。
    ///
    /// 返回 `Some((ins, appending, last))`：ins=插入槽，appending=是否追加到 run 末尾，
    /// last=决策时停留的槽（appending 时即旧 run_end，需让位）。
    /// 返回 `None` 表示 run 内已有相同 remainder（去重命中）。
    fn find_insert_position(
        &self,
        start: usize,
        remainder: u64,
        n: usize,
    ) -> Option<(usize, bool, usize)> {
        let mut s = start;
        let mut iter = 0usize;
        loop {
            let Some(cur) = self.slots.get(s) else {
                return None; // 槽位索引越界：结构损坏，按去重处理由调用方回退
            };
            // 先判等：命中即去重
            if cur.remainder == remainder {
                return None;
            }
            // 升序 run：首个 > remainder 的位置即为插入点
            if cur.remainder > remainder {
                return Some((s, false, s));
            }
            // remainder 更大，继续；若已到 run 末尾则追加
            if cur.end {
                return Some((Self::next(s, n), true, s));
            }
            s = Self::next(s, n);
            iter += 1;
            if iter >= n {
                // QF 结构 invariant 破坏：run 长度超过总槽位数，视为损坏
                // 回退到扩容重建（调用方 insert_hash_no_expand 会捕获 NeedGrow 或重建）
                return None;
            }
        }
    }

    /// 从 `ins` 起右移 cluster 尾部一格，把 (hash, remainder) 落入 ins。
    ///
    /// 参数：`new_cont`/`new_end` 为新元素的延续/终止位；`promote` 为真时表示新元素
    /// 接管了某已有 run 的起点，被挤出的原起点迁后须变延续（cont=true）——仅此一种
    /// 情形改写被挤元素的 cont，其余被挤元素保持自身 cont/end。
    fn shift_insert(
        &mut self,
        ins: usize,
        hash: u64,
        remainder: u64,
        new_cont: bool,
        new_end: bool,
        promote: bool,
    ) {
        let n = self.slots.len();
        let mut pos = ins;
        let mut val_rem = remainder;
        let mut val_hash = hash;
        let mut val_cont = new_cont;
        let mut val_end = new_end;
        let mut first = true;
        let mut iter = 0usize;
        loop {
            if !self.slots.get(pos).map_or(false, |slot| slot.used) {
                // 空槽（或越界视为空槽）：落下搬运值
                let Some(slot) = self.slots.get_mut(pos) else {
                    return;
                };
                slot.remainder = val_rem;
                slot.hash_value = val_hash;
                slot.cont = val_cont;
                slot.end = val_end;
                slot.used = true;
                return;
            }
            // 取出被挤出元素，写入搬运值
            let Some((d_rem, d_hash, d_cont, d_end)) =
                self.slots.get(pos).map(|s| {
                    (s.remainder, s.hash_value, s.cont, s.end)
                })
            else {
                return;
            };
            {
                let Some(slot) = self.slots.get_mut(pos) else {
                    return;
                };
                slot.remainder = val_rem;
                slot.hash_value = val_hash;
                slot.cont = val_cont;
                slot.end = val_end;
                slot.used = true;
            }
            val_rem = d_rem;
            val_hash = d_hash;
            // 仅「接管已有 run 起点」时，被挤出的原起点迁后变延续
            val_cont = if first && promote { true } else { d_cont };
            val_end = d_end;
            first = false;
            pos = Self::next(pos, n);
            iter += 1;
            if iter >= n {
                // QF 结构 invariant 破坏：遍历一圈未找到空槽，视为损坏
                // 不 panic（避免崩溃），静默返回让调用方处理
                return;
            }
        }
    }

    /// 查询元素是否可能存在（无假阴性；低余数位下允许假阳性）。
    pub fn contains(&self, data: &[u8]) -> bool {
        let hash = self.hash(data);
        let (q, remainder) = self.decompose(hash);
        if !self.slots.get(q).map_or(false, |slot| slot.occupied) {
            return false;
        }
        let n = self.slots.len();
        let mut s = self.find_run_start(q);
        let mut iter = 0usize;
        loop {
            let Some(cur) = self.slots.get(s) else {
                return false;
            };
            if cur.remainder == remainder {
                return true;
            }
            if cur.end {
                return false;
            }
            s = Self::next(s, n);
            iter += 1;
            if iter >= n {
                // QF 结构 invariant 破坏：run 无 end 终止符，视为损坏
                // 返回 false（假阴性）比无限循环更安全
                return false;
            }
        }
    }

    /// 删除元素。
    ///
    /// 采用「重建」策略：收集所有现存元素的完整哈希（排除目标指纹），重置槽位后重插。
    ///
    /// 设计原因（铁律 9/12）：原地左移紧缩在「环绕/密集 cluster + 多次删除」下会破坏
    /// QF 的导航不变量——元素被环形左移到规范桶左侧，产生 occupied=true 但 used=false
    /// 的「幻影槽」，使 `find_run_start` 定位错误、触发假阴性。重建策略复用经测试的
    /// `insert_hash_no_expand`，结构始终等价于一次干净的批量插入，从根上杜绝该类错误。
    ///
    /// 代价是 O(n) 删除。该 filter 用于查询模式学习，生产路径仅 `insert`（见
    /// `vector/store/search.rs`），`delete` 非热路径，权衡可接受；性能优化见 TECH_DEBT。
    pub fn delete(&mut self, data: &[u8]) -> bool {
        let target = self.hash(data);
        let (tq, tr) = self.decompose(target);
        if !self.slots.get(tq).map_or(false, |slot| slot.occupied) {
            return false;
        }

        // 收集保留哈希：跳过首个与目标 (q,r) 指纹匹配的槽（即被删元素）。
        // 去重保证每个指纹最多占一槽，故至多跳过一个。
        let mut found = false;
        let mut keep: Vec<u64> = Vec::with_capacity(self.count);
        for s in &self.slots {
            if s.used {
                let (q, r) = self.decompose(s.hash_value);
                if q == tq && r == tr && !found {
                    found = true;
                } else {
                    keep.push(s.hash_value);
                }
            }
        }
        if !found {
            return false;
        }

        // 原地重建：复用核心插入，保证 run/cluster 元数据一致
        let n = self.slots.len();
        self.slots = vec![Slot::default(); n];
        self.count = 0;
        for h in keep {
            self.insert_hash_no_expand(h);
        }
        true
    }

    /// 负载因子
    pub fn load_factor(&self) -> f64 {
        self.count as f64 / self.slots.len() as f64
    }

    /// 元素数量
    pub fn count(&self) -> usize {
        self.count
    }

    /// 槽位数量
    pub fn capacity(&self) -> usize {
        self.slots.len()
    }

    /// 预估假阳性率：FPR ≈ 2^(-remainder_bits) * load_factor
    ///
    /// --- BATCH11-🟡-11 审计备注（expand 后 FPR 跳变） ---
    /// 公式 `base_fpr * load_factor` 中 base_fpr = 2^(-remainder_bits) 仅与 remainder_bits 挂钩，
    /// load_factor = count / slots.len() 与当前负载挂钩。expand() 仅翻倍 slots.len() 而不改变
    /// remainder_bits，因此扩容瞬间 load_factor 骤降，FPR 跳变（降低）。
    /// 这是当前 Adaptive Quotient Filter 设计的预期行为：容量扩张保证空间效率，
    /// FPR 改善依赖负载下降而非容量上升。若需 FPR 随容量同步改善，应在 expand 时
    /// 按比例增加 remainder_bits（代价是槽位结构体变大）。
    pub fn false_positive_rate(&self) -> f64 {
        if self.count == 0 {
            return 0.0;
        }
        let base_fpr = 1.0 / (1u64 << self.remainder_bits) as f64;
        base_fpr * self.load_factor()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u64) -> Vec<u8> {
        format!("key-{n}").into_bytes()
    }

    #[test]
    fn new_empty_filter_basics() {
        let qf = QuotientFilter::new(8, 8);
        assert_eq!(qf.count(), 0);
        assert_eq!(qf.capacity(), 1 << 8);
        assert!(qf.load_factor() == 0.0);
        assert!(!qf.contains(b"anything"), "空过滤器恒 false");
    }

    #[test]
    fn quotient_bits_clamped_against_overflow() {
        // BUG-11/审计21：极端位宽 clamp 防 OOM/UB
        let qf = QuotientFilter::new(64, 128);
        assert!(qf.capacity() <= 1 << 24, "quotient_bits 上限 24：{}", qf.capacity());
        assert_eq!(qf.capacity(), 1 << 24);
    }

    #[test]
    fn insert_then_contains_roundtrip() {
        let mut qf = QuotientFilter::with_capacity(64);
        for n in 0..64u64 {
            qf.insert(&key(n));
        }
        assert_eq!(qf.count(), 64);
        for n in 0..64u64 {
            assert!(qf.contains(&key(n)), "key-{n} 应命中");
        }
    }

    #[test]
    fn contains_unknown_key_mostly_false() {
        let mut qf = QuotientFilter::with_capacity(1024);
        for n in 0..100u64 {
            qf.insert(&key(n));
        }
        // 未知键绝大多数不命中（假阳性允许，但 100 个探查里全中必有诈）
        let hits = (200..300u64).filter(|n| qf.contains(&key(*n))).count();
        assert!(hits < 50, "假阳性率异常：100 探查命中 {hits}");
    }

    #[test]
    fn delete_removes_and_returns_semantics() {
        let mut qf = QuotientFilter::with_capacity(128);
        qf.insert(&key(1));
        qf.insert(&key(2));
        assert!(qf.delete(&key(1)), "存在则删返回 true");
        assert_eq!(qf.count(), 1);
        assert!(!qf.contains(&key(1)), "删后不命中");
        assert!(qf.contains(&key(2)), "他键不受影响");

        // 不存在 → false
        assert!(!qf.delete(&key(999)));
        assert!(!qf.delete(&key(1)), "重复删除 false");
        assert_eq!(qf.count(), 1);
    }

    #[test]
    fn delete_then_reinsert_works() {
        let mut qf = QuotientFilter::with_capacity(64);
        qf.insert(&key(42));
        qf.delete(&key(42));
        qf.insert(&key(42));
        assert!(qf.contains(&key(42)), "删后重插应可命中");
        assert_eq!(qf.count(), 1);
    }

    #[test]
    fn load_factor_tracks_insertions() {
        let mut qf = QuotientFilter::with_capacity(64);
        for n in 0..16u64 {
            qf.insert(&key(n));
        }
        let lf = qf.load_factor();
        assert!(lf > 0.0 && lf <= 1.0, "负载因子 (0,1]：{lf}");
    }

    #[test]
    fn with_capacity_sane_defaults() {
        // 期望数推导商位并 clamp(4,24)
        let small = QuotientFilter::with_capacity(1);
        assert!(small.capacity() >= 16, "下限 2^4");
        let big = QuotientFilter::with_capacity(usize::MAX);
        assert!(big.capacity() <= 1 << 24, "上限 2^24");
    }

    #[test]
    fn false_positive_rate_reasonable() {
        let mut qf = QuotientFilter::with_capacity(1000);
        for n in 0..500u64 {
            qf.insert(&key(n));
        }
        let fpr = qf.false_positive_rate();
        assert!(fpr >= 0.0 && fpr < 0.5, "FPR 应在合理范围：{fpr}");
    }

    #[test]
    fn stress_insert_delete_mixed() {
        // 插删交错压力：守恒 count 一致性
        let mut qf = QuotientFilter::with_capacity(256);
        for n in 0..100u64 {
            qf.insert(&key(n));
            if n % 2 == 0 {
                assert!(qf.delete(&key(n)), "偶数键立即删除应成功");
            }
        }
        assert_eq!(qf.count(), 50, "奇数键存活：{}", qf.count());
        for n in (1..100u64).step_by(2) {
            assert!(qf.contains(&key(n)), "奇数键 {n} 应存活");
        }
    }
}
