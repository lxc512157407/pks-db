use std::sync::OnceLock;
#[derive(Debug, Clone, Default)]
pub struct NullMask {
    bits: Vec<bool>,
    null_count: OnceLock<usize>,
}

impl NullMask {
    pub fn new(bits: Vec<bool>) -> Self {
        Self {
            bits,
            null_count: OnceLock::new(),
        }
    }

    /// NULL 行数（`bits[i] == true` 计 1）；首次调用计数一次后 O(1)。
    pub fn null_count(&self) -> usize {
        *self
            .null_count
            .get_or_init(|| self.bits.iter().filter(|b| **b).count())
    }

    /// 位图原文（需要 `&[bool]` 的消费方显式取用）。
    pub fn bits(&self) -> &[bool] {
        &self.bits
    }

    /// 原地追加位图（chunk 拼接路径）。缓存计数随之失效——`take` 清空后
    /// 下次 `null_count()` 惰性重算，绝不返回拼接前的旧计数（谎报防线）。
    pub fn extend_from_slice(&mut self, other: &[bool]) {
        self.bits.extend_from_slice(other);
        self.null_count.take();
    }
}

impl std::ops::Deref for NullMask {
    type Target = [bool];
    fn deref(&self) -> &[bool] {
        &self.bits
    }
}

impl From<Vec<bool>> for NullMask {
    fn from(bits: Vec<bool>) -> Self {
        Self::new(bits)
    }
}

// ────────────────── 覆盖测试 ──────────────────

#[cfg(test)]
mod nullmask_tests {
    use super::*;

    #[test]
    fn new_counts_nulls() {
        let m = NullMask::new(vec![false, true, false, true, true]);
        assert_eq!(m.null_count(), 3);
        assert_eq!(m.bits(), &[false, true, false, true, true]);
    }

    #[test]
    fn empty_mask_zero_count() {
        let m = NullMask::new(Vec::new());
        assert_eq!(m.null_count(), 0);
    }

    #[test]
    fn extend_appends() {
        let mut m = NullMask::new(vec![true]);
        m.extend_from_slice(&[false, true]);
        assert_eq!(m.bits().len(), 3);
        assert_eq!(m.null_count(), 2);
    }

    #[test]
    fn extend_empty_slice_noop() {
        let mut m = NullMask::new(vec![true]);
        m.extend_from_slice(&[]);
        assert_eq!(m.null_count(), 1);
    }
}
