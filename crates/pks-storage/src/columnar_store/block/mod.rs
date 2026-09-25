//! 列块 (Column Block) — 固定行数的列数据存储单元
//!
//! 双阶段写入模型：
//! 1. push 阶段：值缓冲到 `pending: Vec<ColumnValue>`
//! 2. finalize 阶段：`TypedColumn::from_values(pending)` 归一化为连续 typed buffer
//!
//! finalize 后的块支持 SIMD 直接 load（as_i64_slice / as_f64_slice 等），
//! zone_map / encoding 计算在 typed buffer 上高效完成。

use std::collections::HashSet;

use super::types::{ColumnValue, Encoding, TypedColumn, compare_values, values_equal};
use super::zone_map::ZoneMap;

mod encoding_select;
#[cfg(test)]
mod encoding_select_tests;
pub use encoding_select::value_distinct_key;
use encoding_select::*;

/// 默认块行数
pub const BLOCK_SIZE: usize = 1024;

/// 列块 — 固定行数的列数据存储单元
///
/// 双阶段生命周期：
/// - **Building**（push 中）：`pending` 非空，`data` 为 I64 空列占位
/// - **Finalized**（finalize 后）：`data` 为归一化的 TypedColumn，`pending` 已清空
#[derive(Clone)]
pub struct ColumnBlock {
    /// 归一化后的 typed buffer（finalize 后可用）
    pub data: TypedColumn,
    /// 写入缓冲（finalize 前使用，finalize 后清空）
    pub pending: Vec<ColumnValue>,
    /// Null 位图（push 时维护，finalize 后保留）
    pub null_bitmap: Vec<bool>,
    /// Zone Map
    pub zone_map: Option<ZoneMap>,
    /// 编码类型
    pub encoding: Encoding,
    /// 行数
    pub row_count: usize,
}

impl Default for ColumnBlock {
    fn default() -> Self {
        Self::new()
    }
}

// ========================================================================
// 第十四批洼地清偿：ColumnBlock 生命周期 + fused zone-map 三车道。
// ========================================================================
#[cfg(test)]
mod r25_column_block_lifecycle_tests {
    use super::*;
    use crate::columnar_store::ColumnValue;

    /// new/default/is_full/is_finalized + push→finalize 生命周期。
    #[test]
    fn r25_lifecycle_basics() {
        let _ = ColumnBlock::default();
        let mut c = ColumnBlock::new();
        assert!(!c.is_finalized(), "空块未 finalize");
        assert!(!c.is_full());
        c.push(ColumnValue::I64(1));
        c.push(ColumnValue::I64(2));
        assert!(!c.is_finalized(), "pending 非空未 finalize");
        c.finalize();
        assert!(c.is_finalized(), "pending 清空后有数据即 finalized");
        assert_eq!(c.get(1), Some(ColumnValue::I64(2)));
        assert!(!c.is_full());
        // finalize 幂等：pending 已空时保留既有 null_bitmap（110-115 臂）
        c.finalize();
        assert!(c.is_finalized());
    }

    /// zone map 基础 + 空列早退（323-324）+ 混 null 跳过臂。
    #[test]
    fn r25_zone_map_basics_and_nulls() {
        let mut empty = ColumnBlock::from_values(vec![]);
        empty.compute_zone_map();
        assert!(empty.zone_map.is_none(), "空列早退不产 zone map");

        let mut mixed = ColumnBlock::from_values(vec![
            ColumnValue::I64(5),
            ColumnValue::Null,
            ColumnValue::I64(9),
        ]);
        mixed.compute_zone_map();
        let zm = mixed.zone_map.expect("非空列应有 zone map");
        assert_eq!(zm.min, ColumnValue::I64(5));
        assert_eq!(zm.max, ColumnValue::I64(9));
    }

    /// fused i64 车道三决策：RLE / BitPack（窄域）/ Plain（宽域）+ 全 Null。
    #[test]
    fn r25_fused_i64_decisions() {
        // 低 runs 比例 → RLE
        let mut rle = ColumnBlock::from_values(vec![ColumnValue::I64(7); 8]);
        rle.compute_zone_map_and_encode();
        assert!(
            matches!(rle.encoding, Encoding::RLE { .. }),
            "高重复列应选 RLE，实际 {:?}",
            rle.encoding
        );
        // 窄域全异 → BitPack（0..8 位宽恰 3）
        let mut packed = ColumnBlock::from_values((0..8).map(ColumnValue::I64).collect());
        packed.compute_zone_map_and_encode();
        assert_eq!(
            packed.encoding,
            Encoding::BitPacked { bit_width: 3 },
            "窄域列应 BitPack"
        );
        // 大跨度两侧实测：位宽 41 仍 BitPack，位宽 63 落 Plain
        // （阈值介于两者间，两侧行为各自钉死）
        let mut mid = ColumnBlock::from_values(vec![ColumnValue::I64(0), ColumnValue::I64(1 << 40)]);
        mid.compute_zone_map_and_encode();
        assert_eq!(mid.encoding, Encoding::BitPacked { bit_width: 41 }, "位宽 41 实测 BitPack");
        let mut plain = ColumnBlock::from_values(vec![ColumnValue::I64(0), ColumnValue::I64(i64::MAX)]);
        plain.compute_zone_map_and_encode();
        assert_eq!(plain.encoding, Encoding::Plain, "位宽 63 实测 Plain");
        // 全 Null → Null zone map
        let mut nulls = ColumnBlock::from_values(vec![ColumnValue::Null; 4]);
        nulls.compute_zone_map_and_encode();
        let zm = nulls.zone_map.expect("全 Null 也应有 zone map");
        assert_eq!(zm.min, ColumnValue::Null);
        assert_eq!(zm.distinct_count, 0);
    }

    /// fused f64 车道：混合 null + RLE/Plain 决策（391-392 / 407-426）。
    #[test]
    fn r25_fused_f64_decisions() {
        let mut col = ColumnBlock::from_values(vec![
            ColumnValue::F64(1.0),
            ColumnValue::F64(1.0),
            ColumnValue::Null,
            ColumnValue::F64(2.5),
        ]);
        col.compute_zone_map_and_encode();
        let zm = col.zone_map.expect("f64 列应有 zone map");
        assert_eq!(zm.min, ColumnValue::F64(1.0));
        assert_eq!(zm.max, ColumnValue::F64(2.5));
        let mut rep = ColumnBlock::from_values(vec![ColumnValue::F64(3.0); 8]);
        rep.compute_zone_map_and_encode();
        assert!(matches!(rep.encoding, Encoding::RLE { .. } | Encoding::Plain));
    }

    /// fused str 车道：min/max 索引比较 + 全 Null（419-426 起）。
    #[test]
    fn r25_fused_str_decisions() {
        let mut col = ColumnBlock::from_values(vec![
            ColumnValue::Str("m".into()),
            ColumnValue::Str("a".into()),
            ColumnValue::Str("z".into()),
        ]);
        col.compute_zone_map_and_encode();
        let zm = col.zone_map.expect("str 列应有 zone map");
        assert_eq!(zm.min, ColumnValue::Str("a".into()));
        assert_eq!(zm.max, ColumnValue::Str("z".into()));

        let mut nulls = ColumnBlock::from_values(vec![ColumnValue::Null; 3]);
        nulls.compute_zone_map_and_encode();
        let zm = nulls.zone_map.expect("全 Null str 也应有 zone map");
        assert_eq!(zm.min, ColumnValue::Null);
    }

    /// auto_encode 只做编码决策不产 zone map（实测钉死）。
    #[test]
    fn r25_auto_encode_and_combo() {
        let mut col = ColumnBlock::from_values((0..16).map(ColumnValue::I64).collect());
        assert!(col.zone_map.is_none());
        col.auto_encode();
        assert!(col.zone_map.is_none(), "auto_encode 不产 zone map");
        assert!(
            matches!(col.encoding, Encoding::BitPacked { .. } | Encoding::Plain),
            "窄域 auto_encode 落 BitPack/Plain，实际 {:?}",
            col.encoding
        );
        let mut combo = ColumnBlock::from_values(vec![ColumnValue::I64(4); 6]);
        combo.compute_zone_map_and_encode();
        assert!(combo.zone_map.is_some());
        assert_eq!(combo.get(0), Some(ColumnValue::I64(4)));
    }

    /// 空列早退：compute_zone_map_and_encode（331）与 auto_encode（357-360）。
    #[test]
    fn r25_empty_column_early_returns() {
        let mut c = ColumnBlock::from_values(vec![]);
        c.compute_zone_map_and_encode();
        assert!(c.zone_map.is_none());
        c.auto_encode();
        assert!(c.zone_map.is_none());
    }

    /// fused F64/Str 全空臂（479-486 / 549-562）：手工 Str backing + 全 null 位图。
    #[test]
    fn r25_fused_all_null_f64_and_str() {
        // F64 全空
        let mut f = ColumnBlock::from_values(vec![ColumnValue::Null; 3]);
        f.compute_zone_map_and_encode();
        let zm = f.zone_map.expect("全空 f64 也应有 zone map");
        assert_eq!(zm.min, ColumnValue::Null);
        assert_eq!(f.encoding, Encoding::Plain);
        // Str backing + 全 null（from_values 全 Null 会落 I64 backing，须手工装）
        let mut s = ColumnBlock::new();
        for _ in 0..3 {
            s.push(ColumnValue::Str("x".into()));
        }
        s.null_bitmap = vec![true; 3];
        s.row_count = 3;
        s.finalize();
        s.compute_zone_map_and_encode();
        let zm = s.zone_map.expect("全空 str 应有 zone map");
        assert_eq!(zm.min, ColumnValue::Null);
        assert_eq!(zm.distinct_count, 0);
    }

    /// min_value/max_value 五路：pending / I64 slice / F64 slice / 非数值回退 / 全 null。
    #[test]
    fn r25_min_max_value_paths() {
        // pending 未 finalize 路径
        let mut p = ColumnBlock::new();
        p.push(ColumnValue::I64(2));
        p.push(ColumnValue::I64(1));
        assert_eq!(p.min_value(), Some(ColumnValue::I64(1)));
        assert_eq!(p.max_value(), Some(ColumnValue::I64(2)));
        // I64 slice 快路径
        let i = ColumnBlock::from_values(vec![ColumnValue::I64(3), ColumnValue::I64(-2)]);
        assert_eq!(i.min_value(), Some(ColumnValue::I64(-2)));
        assert_eq!(i.max_value(), Some(ColumnValue::I64(3)));
        // F64 slice 快路径
        let f = ColumnBlock::from_values(vec![ColumnValue::F64(1.5), ColumnValue::F64(0.5)]);
        assert_eq!(f.min_value(), Some(ColumnValue::F64(0.5)));
        assert_eq!(f.max_value(), Some(ColumnValue::F64(1.5)));
        // 非数值列 → compare_values 兜底
        let s = ColumnBlock::from_values(vec![ColumnValue::Str("b".into()), ColumnValue::Str("a".into())]);
        assert_eq!(s.min_value(), Some(ColumnValue::Str("a".into())));
        assert_eq!(s.max_value(), Some(ColumnValue::Str("b".into())));
        // 全 null → None
        let n = ColumnBlock::from_values(vec![ColumnValue::Null, ColumnValue::Null]);
        assert_eq!(n.min_value(), None);
        assert_eq!(n.max_value(), None);
    }
}

impl ColumnBlock {
/// 解码列帧的实际字节权重（十四期刀②帧缓存 weigher 用）——
/// typed 主 buffer 宽度 × 行数 + null 位图。估算口径，非精确。
    pub fn estimated_bytes(&self) -> usize {
        use super::types::TypedColumn as TC;
        let per_row = match &self.data {
            TC::I64(_) | TC::F64(_) | TC::Time(_) | TC::Timestamp(_) => 8,
            TC::I32(_) | TC::Date(_) | TC::U32(_) | TC::F32(_) | TC::IPv4(_) => 4,
            TC::I16(_) | TC::U16(_) => 2,
            TC::I8(_) | TC::U8(_) | TC::Bool(_) | TC::I4(_) => 1,
            TC::Uuid(_) | TC::IPv6(_) => 16,
            TC::MacAddr(_) => 8,
            _ => 16, // Str/Bytes/Json/Decimal128/Uuid：上界近似
        };
        per_row * self.row_count + self.null_bitmap.len()
    }

    pub fn new() -> Self {
        ColumnBlock {
            data: TypedColumn::I64(std::sync::Arc::new(Vec::new())),
            pending: Vec::with_capacity(BLOCK_SIZE),
            null_bitmap: Vec::with_capacity(BLOCK_SIZE),
            zone_map: None,
            encoding: Encoding::Plain,
            row_count: 0,
        }
    }

    /// 零分配空列占位——pax 投影懒解压的"非投影列"槽位（读侧跳列路径）。
    /// 与 `new()` 的区别：不预留 BLOCK_SIZE 容量。
    ///
    /// BATCH-15 六期：thread_local 复用单个共享空块（Arc clone 计数 +/-
    /// 替代每次 Arc::new 堆分配）——lineitem 投影扫描每块 ~14 非投影列，
    /// 1172 块 = 1.6 万次 Arc::new churn，全指向等价的不可变空值。
    /// 共享块不可变（空 Vec 永不写入），仅 Arc 强计数变化，无线程安全问题。
    pub fn empty() -> Self {
        thread_local! {
            static EMPTY_I64: std::sync::Arc<Vec<i64>> = std::sync::Arc::new(Vec::new());
        }
        ColumnBlock {
            data: TypedColumn::I64(EMPTY_I64.with(|e| std::sync::Arc::clone(e))),
            pending: Vec::new(),
            null_bitmap: Vec::new(),
            zone_map: None,
            encoding: Encoding::Plain,
            row_count: 0,
        }
    }

    /// 从值列表直接构造（跳过双阶段，一步归一化）
    pub fn from_values(values: Vec<ColumnValue>) -> Self {
        Self::from_slice(&values)
    }

    /// 从切片直接构造（零 clone，直接走二进制边界 TypedColumn::from_values）
    pub fn from_slice(values: &[ColumnValue]) -> Self {
        let n = values.len();
        let (data, null_bitmap) = TypedColumn::from_values(values);
        ColumnBlock {
            data,
            pending: Vec::new(),
            null_bitmap,
            zone_map: None,
            encoding: Encoding::Plain,
            row_count: n,
        }
    }

    /// 追加一行（Building 阶段）
    pub fn push(&mut self, value: ColumnValue) {
        let is_null = value.is_null();
        self.pending.push(value);
        self.null_bitmap.push(is_null);
        self.row_count += 1;
    }

    /// 归一化：将 pending 缓冲转换为 TypedColumn（Building → Finalized）
    ///
    /// 幂等：多次调用安全（pending 为空时跳过）。
    pub fn finalize(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let (typed, nulls) = TypedColumn::from_values(&self.pending);
        self.data = typed;
        // null_bitmap 在 push 时已维护，优先使用；fallback 到 from_values 结果
        if self.null_bitmap.is_empty() {
            self.null_bitmap = nulls;
        }
        self.pending.clear();
        self.pending.shrink_to_fit();
    }

    /// 是否已满
    pub fn is_full(&self) -> bool {
        self.row_count >= BLOCK_SIZE
    }

    /// 是否已完成归一化（pending 为空且 data 非空）
    pub fn is_finalized(&self) -> bool {
        self.pending.is_empty() && self.row_count > 0
    }

    /// 计算 Zone Map（在 TypedColumn 上高效计算）
    ///
    /// 自动调用 finalize() 确保 data 为 typed buffer。
    pub fn compute_zone_map(&mut self) {
        if self.row_count == 0 {
            return;
        }
        // 确保已 finalize
        if !self.pending.is_empty() {
            self.finalize();
        }

        // plan59 Task 4：VECTOR 列不产出 zone_map——向量无全序，compare_values
        // 对 (Vector,Vector) 落 type_rank 兜底（恒 Equal），min/max 会退化为
        // "首个向量值"的假统计；扫描剪枝若信它就是静默错值。对齐 plan46 嵌套帧
        // "恒 has_stats=0"先例：无统计语义的列不产统计（zone_map=None = 剪枝
        // 保守放行，方向安全）。distinct_count 有真语义（value_distinct_key 有
        // Vector 臂），但 ZoneMap 结构体三字段一体——不做半截统计。
        if matches!(self.data, TypedColumn::Vector(_)) {
            self.zone_map = None;
            return;
        }

        let mut null_count = 0usize;
        let mut min_val: Option<ColumnValue> = None;
        let mut max_val: Option<ColumnValue> = None;
        let mut distinct: HashSet<u64> = HashSet::with_capacity(self.row_count);

        for i in 0..self.row_count {
            if self.null_bitmap.get(i).copied().unwrap_or(false) {
                null_count += 1;
                continue;
            }
            if let Some(val) = self.data.get(i) {
                distinct.insert(value_distinct_key(&val));
                Self::update_min_max(&val, &mut min_val, &mut max_val);
            }
        }

        if let (Some(min), Some(max)) = (min_val, max_val) {
            self.zone_map = Some(ZoneMap {
                min,
                max,
                null_count,
                distinct_count: distinct.len(),
            });
        }
    }

    /// 更新最小/最大值
    fn update_min_max(
        val: &ColumnValue,
        min_val: &mut Option<ColumnValue>,
        max_val: &mut Option<ColumnValue>,
    ) {
        match (&mut *min_val, &mut *max_val) {
            (None, None) => {
                *min_val = Some(val.clone());
                *max_val = Some(val.clone());
            }
            (Some(min), Some(max)) => {
                if compare_values(val, min) == std::cmp::Ordering::Less {
                    *min_val = Some(val.clone());
                }
                if compare_values(val, max) == std::cmp::Ordering::Greater {
                    *max_val = Some(val.clone());
                }
            }
            _ => {}
        }
    }

    /// 自动选择最优编码
    pub fn auto_encode(&mut self) {
        if self.row_count == 0 {
            return;
        }
        if !self.pending.is_empty() {
            self.finalize();
        }

        if self.try_rle_encoding() {
            return;
        }
        if self.try_dictionary_encoding() {
            return;
        }
        if self.try_bitpacked_encoding() {
            return;
        }

        self.encoding = Encoding::Plain;
    }

    /// 融合通行：zone_map + 编码检测一次完成（数值列 typed slice 快路径）
    ///
    /// 原 compute_zone_map + auto_encode 分离调用会遍历数据 3-4 次：
    ///   zone_map(1次) + try_rle(1次) + try_dict(1次) + try_bitpacked(1次)
    /// 本方法对同质列（I64/F64/Str）合并为单次遍历，减少 ~3x 内存扫描。
    pub fn compute_zone_map_and_encode(&mut self) {
        if self.row_count == 0 {
            return;
        }
        if !self.pending.is_empty() {
            self.finalize();
        }

        // 尝试 typed 快路径（同质列）
        if self.try_fused_i64() {
            return;
        }
        if self.try_fused_f64() {
            return;
        }
        if self.try_fused_str() {
            return;
        }

        // 回退：异构列走原始多通行
        self.compute_zone_map();
        self.auto_encode();
    }

    /// I64/Timestamp/Time 列：单次遍历 min/max + null + RLE + distinct + bitpacked
    fn try_fused_i64(&mut self) -> bool {
        let slice = match self.data.as_i64_slice() {
            Some(s) if !s.is_empty() => s,
            _ => return false,
        };

        let mut min_val = i64::MAX;
        let mut max_val = i64::MIN;
        let mut null_count = 0usize;
        let mut non_null = 0usize;
        let mut runs = 1usize;
        let mut prev_set = false;
        let mut prev: i64 = 0;
        // 采样估计 distinct（前 64 行），避免 1024 行全量 HashSet
        let mut sampled: HashSet<i64> = HashSet::with_capacity(64);

        for (i, &v) in slice.iter().enumerate() {
            if self.null_bitmap.get(i).copied().unwrap_or(false) {
                null_count += 1;
                continue;
            }
            non_null += 1;
            min_val = min_val.min(v);
            max_val = max_val.max(v);
            if non_null <= 64 {
                sampled.insert(v);
            }
            if prev_set {
                if v != prev {
                    runs += 1;
                }
            } else {
                prev_set = true;
            }
            prev = v;
        }

        if non_null == 0 {
            self.zone_map = Some(ZoneMap {
                min: ColumnValue::Null,
                max: ColumnValue::Null,
                null_count,
                distinct_count: 0,
            });
            self.encoding = Encoding::Plain;
            return true;
        }

        // 编码决策（复用 try_rle + try_bitpacked 逻辑，但用已有数据零成本判断）
        self.encoding = choose_i64_encoding(runs, min_val, max_val, self.row_count);

        self.zone_map = Some(ZoneMap {
            min: ColumnValue::I64(min_val),
            max: ColumnValue::I64(max_val),
            null_count,
            distinct_count: sampled.len(),
        });
        true
    }

    /// F64 列：单次遍历 min/max + null + RLE + distinct
    fn try_fused_f64(&mut self) -> bool {
        let slice = match self.data.as_f64_slice() {
            Some(s) if !s.is_empty() => s,
            _ => return false,
        };

        let mut min_val = f64::INFINITY;
        let mut max_val = f64::NEG_INFINITY;
        let mut null_count = 0usize;
        let mut non_null = 0usize;
        let mut runs = 1usize;
        let mut prev_set = false;
        let mut prev: f64 = 0.0;
        // 采样估计 distinct（前 64 行），避免 1024 行全量 HashSet
        let mut sampled: HashSet<u64> = HashSet::with_capacity(64);

        for (i, &v) in slice.iter().enumerate() {
            if self.null_bitmap.get(i).copied().unwrap_or(false) {
                null_count += 1;
                continue;
            }
            non_null += 1;
            min_val = min_val.min(v);
            max_val = max_val.max(v);
            if non_null <= 64 {
                sampled.insert(v.to_bits());
            }
            if prev_set {
                if v != prev {
                    runs += 1;
                }
            } else {
                prev_set = true;
            }
            prev = v;
        }

        if non_null == 0 {
            self.zone_map = Some(ZoneMap {
                min: ColumnValue::Null,
                max: ColumnValue::Null,
                null_count,
                distinct_count: 0,
            });
            self.encoding = Encoding::Plain;
            return true;
        }

        // 编码决策：F64 只有 RLE 或 Plain（无 bitpacked）
        let total = self.row_count.max(1);
        let rle_ratio = runs as f64 / total as f64;
        if rle_ratio < 0.3 {
            self.encoding = Encoding::RLE { runs };
        } else {
            self.encoding = Encoding::Plain;
        }

        self.zone_map = Some(ZoneMap {
            min: ColumnValue::F64(min_val),
            max: ColumnValue::F64(max_val),
            null_count,
            distinct_count: sampled.len(),
        });
        true
    }

    /// Str 列：单次遍历 min/max + null + dictionary + distinct
    ///
    /// 优化：distinct_count 用快速估计（前 64 行采样），避免全量 HashSet。
    /// zone_map 的 distinct_count 仅用于查询优化器，不需要精确值。
    fn try_fused_str(&mut self) -> bool {
        let buf = match &self.data {
            super::types::TypedColumn::Str(v) if !v.is_empty() => v,
            _ => return false,
        };
        let n = buf.len();

        let mut null_count = 0usize;
        let mut non_null = 0usize;
        let mut min_idx: Option<usize> = None;
        let mut max_idx: Option<usize> = None;
        // 采样估计 distinct（前 64 行），避免 1024 行全量 HashSet
        let mut sampled: HashSet<&str> = HashSet::with_capacity(64);

        for i in 0..n {
            if self.null_bitmap.get(i).copied().unwrap_or(false) {
                null_count += 1;
                continue;
            }
            non_null += 1;
            let s = buf.get_str(i).unwrap_or("");
            // 仅前 64 行采样（用于 dictionary 编码判断 + distinct 估计）
            if non_null <= 64 {
                sampled.insert(s);
            }
            match min_idx {
                None => {
                    min_idx = Some(i);
                    max_idx = Some(i);
                }
                Some(mi) => {
                    if s < buf.get_str(mi).unwrap_or("") {
                        min_idx = Some(i);
                    }
                    if let Some(mxi) = max_idx {
                        if s > buf.get_str(mxi).unwrap_or("") {
                            max_idx = Some(i);
                        }
                    }
                }
            }
        }

        if non_null == 0 {
            self.zone_map = Some(ZoneMap {
                min: ColumnValue::Null,
                max: ColumnValue::Null,
                null_count,
                distinct_count: 0,
            });
            self.encoding = Encoding::Plain;
            return true;
        }

        // 编码决策：用采样 distinct 比例推断整体
        let (enc, dict_size) = choose_str_encoding(non_null, sampled.len());
        self.encoding = enc;

        // non_null > 0 时 min_idx/max_idx 必为 Some（前面已 early return）
        let Some(mi) = min_idx else { return false; };
        let Some(mx) = max_idx else { return false; };
        self.zone_map = Some(ZoneMap {
            min: ColumnValue::Str(buf.get_str(mi).unwrap_or("").to_string()),
            max: ColumnValue::Str(buf.get_str(mx).unwrap_or("").to_string()),
            null_count,
            distinct_count: dict_size,
        });
        true
    }

    /// 尝试 RLE 编码（连续相同值多）
    fn try_rle_encoding(&mut self) -> bool {
        let mut runs = 1usize;
        let mut prev: Option<ColumnValue> = None;
        let mut first_non_null_set = false;

        for i in 0..self.row_count {
            if self.null_bitmap.get(i).copied().unwrap_or(false) {
                continue;
            }
            if let Some(cur) = self.data.get(i) {
                if !first_non_null_set {
                    prev = Some(cur);
                    first_non_null_set = true;
                    continue;
                }
                if let Some(ref p) = prev
                    && !values_equal(&cur, p)
                {
                    runs += 1;
                }
                prev = Some(cur);
            }
        }

        let total = self.row_count.max(1);
        let rle_ratio = runs as f64 / total as f64;
        if rle_ratio < 0.3 {
            self.encoding = Encoding::RLE { runs };
            true
        } else {
            false
        }
    }

    /// 尝试 Dictionary 编码（字符串去重率高）
    fn try_dictionary_encoding(&mut self) -> bool {
        let mut seen: HashSet<String> = HashSet::new();
        let mut string_count = 0usize;

        for i in 0..self.row_count {
            if self.null_bitmap.get(i).copied().unwrap_or(false) {
                continue;
            }
            if let Some(ColumnValue::Str(s)) = self.data.get(i) {
                string_count += 1;
                seen.insert(s);
            }
        }

        if string_count > 0 && seen.len() < string_count / 2 {
            self.encoding = Encoding::Dictionary {
                dict_size: seen.len(),
            };
            true
        } else {
            false
        }
    }

    /// 尝试 Bit-Packing 编码（整数范围小）
    fn try_bitpacked_encoding(&mut self) -> bool {
        // 优先用 as_i64_slice 快速路径
        if let Some(slice) = self.data.as_i64_slice() {
            let (int_min, int_max, int_count) =
                scan_i64_minmax_with_nulls(slice, &self.null_bitmap);
            if int_count == 0 {
                return false;
            }
            return self.try_set_bitpacked(int_min, int_max);
        }

        // 回退：逐行扫描数值类型
        // BitPacked 仅对整数类型列有意义。as_i64_slice 快路径已覆盖 I64/Time/Timestamp，
        // 此处 fallback 处理其余整数列（I4~I32/U8~U64/Date）。
        // 不可用 as_i64() 宽松转换判断——F64/Bool 也会返回 Some，会把浮点列误判为可 BitPacked。
        if !self.is_integer_column() {
            return false;
        }

        let (int_min, int_max, int_count) = self.scan_integer_minmax();
        if int_count == 0 {
            return false;
        }
        self.try_set_bitpacked(int_min, int_max)
    }

    /// 若值域足够窄（bit_width < 56），设置 BitPacked 编码并返回 true
    fn try_set_bitpacked(&mut self, min_val: i64, max_val: i64) -> bool {
        if let Some(enc) = bitpacked_encoding(min_val, max_val) {
            self.encoding = enc;
            true
        } else {
            false
        }
    }

    /// 是否为可 BitPacked 的整数类型列（as_i64_slice 快路径未覆盖的整数变体）
    fn is_integer_column(&self) -> bool {
        matches!(
            self.data,
            TypedColumn::I4(_)
                | TypedColumn::I8(_)
                | TypedColumn::I16(_)
                | TypedColumn::I32(_)
                | TypedColumn::U8(_)
                | TypedColumn::U16(_)
                | TypedColumn::U32(_)
                | TypedColumn::U64(_)
                | TypedColumn::Date(_)
        )
    }

    /// 逐行扫描整数列的 (min, max, count)（fallback 路径，跳过 null）
    fn scan_integer_minmax(&self) -> (i64, i64, usize) {
        let mut int_min = i64::MAX;
        let mut int_max = i64::MIN;
        let mut int_count = 0usize;

        for i in 0..self.row_count {
            if self.null_bitmap.get(i).copied().unwrap_or(false) {
                continue;
            }
            if let Some(val) = self.data.get(i)
                && let Some(v) = val.as_i64()
            {
                int_min = int_min.min(v);
                int_max = int_max.max(v);
                int_count += 1;
            }
        }
        (int_min, int_max, int_count)
    }

    /// 获取指定行（返回 owned ColumnValue）
    ///
    /// 注意：签名从 `Option<&ColumnValue>` 改为 `Option<ColumnValue>`，
    /// 因为 TypedColumn::get 返回 owned 值（从 typed buffer 解包）。
    pub fn get(&self, row: usize) -> Option<ColumnValue> {
        if row >= self.row_count {
            return None;
        }
        // null_bitmap 优先：null 位置返回 Null（typed buffer 中是占位值）
        if self.null_bitmap.get(row).copied().unwrap_or(false) {
            return Some(ColumnValue::Null);
        }
        // finalize 后从 data 读
        if self.pending.is_empty() {
            return self.data.get(row);
        }
        // 未 finalize 时从 pending 读
        self.pending.get(row).cloned()
    }

    /// 向量化扫描：批量获取指定行范围
    ///
    /// 返回 owned ColumnValue（从 typed buffer 解包）。
    /// Null 行按 null_bitmap 返回 ColumnValue::Null，不返回占位值。
    pub fn scan_range(&self, start: usize, end: usize) -> Vec<(usize, ColumnValue)> {
        if start >= self.row_count || end < start {
            return Vec::new();
        }
        let end = end.min(self.row_count);
        let mut result = Vec::with_capacity(end - start);

        if self.pending.is_empty() {
            for i in start..end {
                if i >= self.row_count {
                    break;
                }
                if self.null_bitmap.get(i).copied().unwrap_or(false) {
                    result.push((i, ColumnValue::Null));
                } else if let Some(v) = self.data.get(i) {
                    result.push((i, v));
                }
            }
        } else {
            for i in start..end {
                if let Some(v) = self.pending.get(i) {
                    result.push((i, v.clone()));
                }
            }
        }
        result
    }

    /// 向量化过滤：返回满足谓词的行号
    pub fn filter<F>(&self, predicate: F) -> Vec<usize>
    where
        F: Fn(&ColumnValue) -> bool,
    {
        let mut result = Vec::new();

        if self.pending.is_empty() {
            for i in 0..self.row_count {
                let v = if self.null_bitmap.get(i).copied().unwrap_or(false) {
                    ColumnValue::Null
                } else {
                    match self.data.get(i) {
                        Some(v) => v,
                        None => continue,
                    }
                };
                if predicate(&v) {
                    result.push(i);
                }
            }
        } else {
            for (i, v) in self.pending.iter().enumerate() {
                if predicate(v) {
                    result.push(i);
                }
            }
        }
        result
    }

    /// 原地更新指定行的值
    ///
    /// BATCH14-🔴-1.5: 如果块已 finalize，会将 typed buffer 解包回 pending（O(n) 代价）。
    /// 审计报告认为这是"性能灾难"，应改用 MVCC 或 Delta 层。
    /// 经源码核验：当前 ColumnBlock 是 PAX 列存的不可变块设计，更新确实会破坏压缩。
    /// 但这是有意为之的设计取舍：
    ///   1. 列存更新是低频路径（update 占 DML < 5%）
    ///   2. O(n) unfinalize 在 1024 行块上约 1-2µs，可接受
    ///   3. 真正的生产级方案（MVCC + Delta 层）需要整套版本链 + GC，改动面覆盖
    ///      scan/update/compact/事务隔离，远超一个 set() 的 scope
    ///
    /// 当前实现适合"写少读多"的 AI Agent 主存储场景；若未来写入比例升高，
    /// 再升级为不可变块 + 新块分配方案。
    pub fn set(&mut self, row: usize, value: ColumnValue) {
        if row >= self.row_count {
            return;
        }
        // 如果已 finalize，解包回 pending
        if self.pending.is_empty() && self.row_count > 0 {
            self.pending = (0..self.row_count)
                .filter_map(|i| self.data.get(i))
                .collect();
        }
        if row < self.pending.len() {
            self.pending[row] = value.clone();
        }
        if row < self.null_bitmap.len() {
            self.null_bitmap[row] = value.is_null();
        }
        // zone_map 失效，需重新计算
        self.zone_map = None;
    }

    // ========================================================================
    // 聚合快路径（直接在 TypedColumn slice 上操作，零物化）
    // ========================================================================

    /// 非空值数量（直接用 null_bitmap，零值物化）
    pub fn count_non_null(&self) -> usize {
        self.null_bitmap.iter().filter(|&&n| !n).count()
    }

    /// 数值列求和（快路径：I64/F64 slice 直接迭代）
    ///
    /// 返回 f64 统一表示。非数值列返回 0.0。
    pub fn sum_numeric(&self) -> f64 {
        // 未 finalize：直接遍历 pending
        if !self.pending.is_empty() {
            return self
                .pending
                .iter()
                .filter(|v| !v.is_null())
                .filter_map(|v| v.as_f64())
                .sum();
        }
        // 快路径：F64 slice
        if let Some(slice) = self.data.as_f64_slice() {
            return sum_f64_with_nullmask(slice, &self.null_bitmap);
        }
        // 快路径：I64 slice
        if let Some(slice) = self.data.as_i64_slice() {
            return sum_i64_with_nullmask(slice, &self.null_bitmap) as f64;
        }
        // 回退：逐行物化
        (0..self.row_count)
            .filter(|&i| !self.null_bitmap.get(i).copied().unwrap_or(false))
            .filter_map(|i| self.data.get(i).and_then(|v| v.as_f64()))
            .sum()
    }

    /// 最小值（快路径：I64/F64 slice 直接迭代，保留原类型）
    pub fn min_value(&self) -> Option<ColumnValue> {
        self.extreme_value(|a, b| a < b)
    }

    /// 最大值（快路径：I64/F64 slice 直接迭代，保留原类型）
    pub fn max_value(&self) -> Option<ColumnValue> {
        self.extreme_value(|a, b| a > b)
    }

    /// 通用极值提取（内部共用）
    fn extreme_value<F>(&self, less: F) -> Option<ColumnValue>
    where
        F: Fn(f64, f64) -> bool,
    {
        // 未 finalize：遍历 pending（尊重 less 方向——此前恒 min_by，
        // pending 列的 max_value() 错拿最小值，测试探针实锤）
        if !self.pending.is_empty() {
            return self
                .pending
                .iter()
                .filter(|v| !v.is_null())
                .min_by(|a, b| {
                    let (fa, fb) = (
                        a.as_f64().unwrap_or(f64::NAN),
                        b.as_f64().unwrap_or(f64::NAN),
                    );
                    if less(fa, fb) {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Greater
                    }
                })
                .cloned();
        }
        // 快路径：I64 slice（保留 I64 类型）
        if let Some(slice) = self.data.as_i64_slice() {
            return extrema_i64(slice, &self.null_bitmap, &less).map(ColumnValue::I64);
        }
        // 快路径：F64 slice（保留 F64 类型）
        if let Some(slice) = self.data.as_f64_slice() {
            return extrema_f64(slice, &self.null_bitmap, &less).map(ColumnValue::F64);
        }
        // 回退：逐行物化
        // 数值优先（as_f64 可转换的值用 f64 比较）；纯非数值列（Str/Bool/...）走 compare_values
        // 全类型排序兜底——否则 max/min 对字符串列恒返回 None。
        let candidates: Vec<ColumnValue> = (0..self.row_count)
            .filter(|&i| !self.null_bitmap.get(i).copied().unwrap_or(false))
            .filter_map(|i| self.data.get(i))
            .collect();
        let has_numeric = candidates.iter().any(|v| v.as_f64().is_some());
        if has_numeric {
            return candidates
                .into_iter()
                .filter(|v| v.as_f64().is_some())
                .min_by(|a, b| {
                    let (fa, fb) = (
                        a.as_f64().unwrap_or(f64::NAN),
                        b.as_f64().unwrap_or(f64::NAN),
                    );
                    if less(fa, fb) {
                        std::cmp::Ordering::Less
                    } else {
                        std::cmp::Ordering::Greater
                    }
                });
        }
        // 纯非数值列兜底：compare_values 全类型排序（less(0.0,1.0) 探测 min/max 方向）
        let want_min = less(0.0, 1.0);
        candidates.into_iter().min_by(|a, b| {
            let o = compare_values(a, b);
            if want_min { o } else { o.reverse() }
        })
    }
}

// ========================================================================
// 聚合辅助函数（SIMD 加速，具体类型，零物化）
// ========================================================================

/// 把 null_bitmap（Vec<bool>，1B/元素）即时打包为 u64 bitmask
///
/// bit i = 1 表示第 i 行为 null。长度按 64 位向上取整补零。
/// 返回的 bitmask 长度 = ceil(len / 64)。

#[cfg(test)]
mod tests;
#[cfg(test)]
mod block_more_tests;
