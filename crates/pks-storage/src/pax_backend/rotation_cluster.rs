//! plan33 W1：旋转窗口聚类——旋转时按聚类键排序，使块 zone map 收缩。
//!
//! 插入点：`register_binary_blocks` 的无锁窗口（schema lock 取 field 信息
//! 之后、par_chunks 并行构建之前）。核心手法是**索引化排序**：只把每行的
//! 聚类键值提取到 `(SortKey, row_idx)` 小数组排序，再按排好的索引一次性
//! permute 行引用——绝不在 sort 比较器里移动 payload（二进制行几 KB，
//! 反复搬运是性能陷阱）。
//!
//! ## 提键器与解码器的镜像契约
//!
//! payload 布局（V2/V3 同构，`build_block_from_raw` 单遍行扫描的镜像）：
//! `[8B presence bitmap][逐 present 字段按 ColKind 编码]…`。提键 = walk 到
//! 聚类键列的偏移处读一个值，**编码语义必须与 `decode_slow_path_field`
//! 逐分支一致**，否则排序依据错值（静默排错块，zone map 全歪——比对拍
//! 失败更危险，因为它不报错）。
//!
//! | ColKind | V3 (!tagged) | V2 (tagged) |
//! |:---|:---|:---|
//! | I64 | 8B raw LE | tag 0x02 + 8B XOR 0x8000… 解码 |
//! | F64 | 8B raw IEEE754 | tag 0x04 + 8B sign-flip 解码 |
//!
//! 尾部回退（tag 不识别时）是 CompactValue 自描述编码（`decode_value_from_bytes`）
//! ——镜像同款回退。Decimal 物理是 Str（`ColKind::from_field_type`），
//! v1 键约束（数值/日期族）下不会遇到；Date/Timestamp 归 I64 定长 8B ✓。
//!
//! ## 排序语义
//!
//! - 键缺失（bitmap 位 0）/ payload 短 / 非数值 CompactValue → 视同 null，
//!   **稳定排尾部**（null 聚一块对 `IS NULL` 也是聚类收益）；
//! - 数值统一升序（i64 位模式 / f64 全序位模式，见 `SortKey`）；
//! - 只在本窗口内排序，窗口间重叠是接受的现实（§2 局部排序数学）。

/// 聚类键约束（plan33 v1）：数值/日期族才可作键。
///
/// Str（含物理为 Str 的 Decimal）变长提键成本高，v2 再开；Bool 无排序意义；
/// 主键点查走 key_index，聚类无益（键选择指引，不在此强制）。
pub fn cluster_key_supported(ft: &pks_common::entity::FieldType) -> bool {
    use pks_common::entity::FieldType;
    matches!(
        ft,
        FieldType::I64
            | FieldType::F64
            | FieldType::Date
            | FieldType::Timestamp
            | FieldType::Serial
    )
}

/// 排序键：定长、可 memcmp 的位模式。
///
/// - i64 直接位模式：负数补码 > 正数位模式会倒序，故符号位翻转归一
///   （i64 → u64 全序：`x as u64 ^ 0x8000…`，标准 IEEE754 total-order 手法）；
/// - f64 同理 sign-flip（负数取反、正数翻符号位）后位模式全序，NaN 归末尾。
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) struct SortKey(u64);

impl SortKey {
    #[inline]
    pub(crate) fn from_i64(v: i64) -> Self {
        SortKey((v as u64) ^ 0x8000_0000_0000_0000)
    }

    #[inline]
    pub(crate) fn from_f64(v: f64) -> Self {
        let bits = v.to_bits();
        // 负数（含 -NaN/-inf）全位取反翻正序；非负翻符号位——IEEE754 位模式
        // 全序化的标准手法，NaN 排最末（与"视同 null 排尾部"一致方向）
        if bits & 0x8000_0000_0000_0000 != 0 {
            SortKey(!bits)
        } else {
            SortKey(bits ^ 0x8000_0000_0000_0000)
        }
    }

    /// null 键（排尾部哨兵：大于一切数值位模式）
    #[inline]
    pub(crate) fn null_last() -> Self {
        SortKey(u64::MAX)
    }
}

/// walk 一行 payload 到目标列并提取聚类键（`build_block_from_raw` 行扫描
/// 的镜像实现）。
///
/// `key_field_idx`：聚类键列号；`col_kinds`：本表物理列类型（与块构建
/// 同源计算）；`tagged`：V2=true / V3=false。返回 None = null/缺失/拿不准
/// （一律 null 语义，稳定排尾部——排序拿不准不能猜）。
pub(crate) fn extract_sort_key(
    payload: &[u8],
    key_field_idx: usize,
    col_kinds: &[super::pax_table_write::ColKind],
    tagged: bool,
) -> Option<SortKey> {
    use super::pax_table_write::ColKind;

    if payload.len() < 8 {
        return None;
    }
    // max_fields 与解码器一致：num_cols.min(64)——超过 64 列的表本就无聚类键
    // （V2/V3 bitmap 只有 64 位），此处直接返回 None 不越界
    if key_field_idx >= 64 || key_field_idx >= col_kinds.len() {
        return None;
    }
    let bitmap = u64::from_le_bytes(payload[0..8].try_into().unwrap_or([0; 8]));
    if bitmap & (1u64 << key_field_idx) == 0 {
        return None; // 列缺失 → null 语义
    }

    let mut pos = 8usize;
    // walk：跳过 key 之前的所有 present 列（编码宽度按 ColKind/格式镜像）
    for (field_idx, &kind) in col_kinds.iter().enumerate().take(key_field_idx) {
        if bitmap & (1u64 << field_idx) == 0 {
            continue; // 缺失列无编码字节
        }
        let width = match (kind, tagged) {
            // V3 定长族：I64/F64/Bool（Bool 定长 1B，与解码器 alloc 一致）
            (ColKind::I64, false) | (ColKind::F64, false) => 8,
            (ColKind::Bool, false) => 1,
            // V2 tag + 定长体
            (ColKind::I64, true) | (ColKind::F64, true) | (ColKind::Bool, true) => {
                tag_width_v2(payload, pos, kind)
            }
            // 变长 Str：V3 u32 前缀 / V2 tag + 变长——直接放弃（v1 键约束下
            // 聚类键列前不可能有 Str 列到达此处？不：前缀列可以是 Str！
            // 正确做法是跳过它，但变长跳过需完整解码长度。为守住"拿不准
            // 不猜"铁律：遇 Str 前缀列返回 None（整行按 null 键排尾部——
            // 若聚类键前存在 Str 列，v1 直接降级不聚类，见 should_sort）
            (ColKind::Str, _) => return None,
        };
        pos += width;
    }

    // 读聚类键值（与 decode_slow_i64/f64 逐分支镜像）
    match col_kinds[key_field_idx] {
        ColKind::I64 => {
            if !tagged {
                read_i64_v3(payload, pos)
            } else {
                read_i64_v2(payload, pos)
            }
        }
        ColKind::F64 => {
            if !tagged {
                read_f64_v3(payload, pos)
            } else {
                read_f64_v2(payload, pos)
            }
        }
        // Bool 无排序意义 / Str v1 不支持——recluster 侧已挡，此处兜底 None
        _ => None,
    }
}

/// V2 tag 值 + 定长体的总宽度（tag 不识别 = CompactValue 回退编码，变长，
/// 返回 u32::MAX 表示"拿不准"→ 调用方整行降级 null 键）。
fn tag_width_v2(payload: &[u8], pos: usize, kind: super::pax_table_write::ColKind) -> usize {
    use super::pax_table_write::ColKind;
    if pos >= payload.len() {
        return u32::MAX as usize;
    }
    match (payload[pos], kind) {
        // 与 decode_slow_i64/f64/bool 的 tag 常量一致：0x02=I64 XOR 9B /
        // 0x04=F64 sign-flip 9B / 0x01=Bool 2B（pax_table_write decode_slow_bool）
        (0x02, ColKind::I64) | (0x04, ColKind::F64) => 9,
        (0x01, ColKind::Bool) => 2,
        // 其它 tag = CompactValue 自描述回退（变长）——拿不准，整行降级
        _ => u32::MAX as usize,
    }
}

#[inline]
fn read_i64_v3(payload: &[u8], pos: usize) -> Option<SortKey> {
    payload
        .get(pos..pos + 8)
        .map(|b| SortKey::from_i64(i64::from_le_bytes(b.try_into().unwrap_or([0; 8]))))
}

#[inline]
fn read_f64_v3(payload: &[u8], pos: usize) -> Option<SortKey> {
    payload
        .get(pos..pos + 8)
        .map(|b| SortKey::from_f64(f64::from_le_bytes(b.try_into().unwrap_or([0; 8]))))
}

#[inline]
fn read_i64_v2(payload: &[u8], pos: usize) -> Option<SortKey> {
    if payload.get(pos) != Some(&0x02) {
        return None; // CompactValue 回退编码 → 拿不准，null 语义
    }
    payload.get(pos + 1..pos + 9).map(|b| {
        SortKey::from_i64(
            (u64::from_le_bytes(b.try_into().unwrap_or([0; 8])) ^ 0x8000_0000_0000_0000) as i64,
        )
    })
}

#[inline]
fn read_f64_v2(payload: &[u8], pos: usize) -> Option<SortKey> {
    if payload.get(pos) != Some(&0x04) {
        return None;
    }
    payload.get(pos + 1..pos + 9).map(|b| {
        let enc = u64::from_le_bytes(b.try_into().unwrap_or([0; 8]));
        // V2 sign-flip 逆变换：解码器同款（encode: 负数取反/非负翻符号位）
        let bits = if enc & 0x8000_0000_0000_0000 != 0 {
            enc ^ 0x8000_0000_0000_0000
        } else {
            !enc
        };
        SortKey::from_f64(f64::from_bits(bits))
    })
}

/// 旋转排序入口：按聚类键对行索引排序后 permute 行引用。
///
/// 返回 permute 后的新 Vec（原 slice 不动）；任何前提不满足返回 None
/// （调用方按未排序原路径走——**排序失败 ≠ 错误，只是不聚类**）。
///
/// 前提（任一不满足 → None，不排序）：
/// - 行数 > adaptive_bs（单块窗口排序无意义且无害，跳过省 CPU）；
/// - 聚类键列前不存在 Str 物理列（变长跳过拿不准 → 整行降级会大面积
///   破坏聚类质量，不如整窗不排，键列选择时自然避开）；
/// - 至少 3/4 的行提到有效键（大面积 null 键 = 聚类无意义，跳过）。
pub(super) fn sort_rows_by_cluster_key<'a>(
    rows: &'a [(i64, &[u8])],
    key_field_idx: usize,
    col_kinds: &[super::pax_table_write::ColKind],
    tagged: bool,
    adaptive_bs: usize,
) -> Option<Vec<(i64, &'a [u8])>> {
    // 键列前的 Str 物理列：整窗放弃（见函数文档）
    if col_kinds
        .iter()
        .take(key_field_idx)
        .any(|k| matches!(k, super::pax_table_write::ColKind::Str))
    {
        return None;
    }
    if rows.len() <= adaptive_bs {
        return None; // 单块窗口：排序不改变分块结果
    }

    // 索引化提键（不移动 payload）
    let mut keyed: Vec<(SortKey, u32)> = Vec::with_capacity(rows.len());
    let mut null_count = 0usize;
    for (idx, (_, payload)) in rows.iter().enumerate() {
        match extract_sort_key(payload, key_field_idx, col_kinds, tagged) {
            Some(k) => keyed.push((k, idx as u32)),
            None => {
                keyed.push((SortKey::null_last(), idx as u32));
                null_count += 1;
            }
        }
    }
    // 大面积 null 键：聚类无意义（null 全聚一块反而让有效键的窗口更碎）
    if null_count * 4 > rows.len() {
        return None;
    }

    // 稳定排序：null_last 相同键按原 idx 序（sort_by 稳定语义 ✓）
    keyed.sort_by_key(|a| a.0);

    // 一次 permute（borrow 回 owned 引用，payload 零拷贝）
    Some(
        keyed
            .into_iter()
            .map(|(_, idx)| (rows[idx as usize].0, rows[idx as usize].1))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn col_kinds_i64_first() -> Vec<super::super::pax_table_write::ColKind> {
        use super::super::pax_table_write::ColKind;
        vec![ColKind::I64, ColKind::I64, ColKind::F64]
    }

    /// V3 行构造：bitmap 全 present + I64 列值
    fn v3_row(key_col: i64, other: i64) -> (i64, Vec<u8>) {
        let mut bitmap = 0u64;
        for i in 0..3 {
            bitmap |= 1 << i;
        }
        let mut payload = Vec::with_capacity(24);
        payload.extend_from_slice(&bitmap.to_le_bytes());
        payload.extend_from_slice(&key_col.to_le_bytes()); // col0 = 聚类键
        payload.extend_from_slice(&other.to_le_bytes()); // col1
        payload.extend_from_slice(&0.5f64.to_le_bytes()); // col2
        (key_col, payload)
    }

    #[test]
    fn sort_key_i64_bit_pattern_total_order() {
        // 负 < 0 < 正（位模式归一后）
        assert!(SortKey::from_i64(-1) < SortKey::from_i64(0));
        assert!(SortKey::from_i64(0) < SortKey::from_i64(1));
        assert!(SortKey::from_i64(i64::MIN) < SortKey::from_i64(i64::MAX));
        assert!(SortKey::from_i64(-100) < SortKey::from_i64(-1));
    }

    #[test]
    fn sort_key_f64_bit_pattern_total_order() {
        assert!(SortKey::from_f64(-2.5) < SortKey::from_f64(-1.0));
        assert!(SortKey::from_f64(-1.0) < SortKey::from_f64(0.0));
        assert!(SortKey::from_f64(0.0) < SortKey::from_f64(1.5));
    }

    #[test]
    fn v3_sort_orders_by_cluster_key_with_null_tail() {
        let rows = vec![v3_row(30, 1), v3_row(10, 2), v3_row(-5, 3), v3_row(20, 4)];
        // 缺失键行（bitmap 位 0）：null 排尾部
        let mut bitmap0 = vec![0u8; 8];
        bitmap0[0] = 0b110; // 只 present col1/col2
        let null_row = (999i64, {
            let mut p = bitmap0.clone();
            p.extend_from_slice(&7i64.to_le_bytes());
            p.extend_from_slice(&0.5f64.to_le_bytes());
            p
        });
        let mut all = rows.clone();
        all.push(null_row);

        let refs: Vec<(i64, &[u8])> = all.iter().map(|(k, p)| (*k, p.as_slice())).collect();
        let sorted = sort_rows_by_cluster_key(&refs, 0, &col_kinds_i64_first(), false, 2).unwrap();
        let keys: Vec<i64> = sorted.iter().map(|(k, _)| *k).collect();
        assert_eq!(keys, vec![-5, 10, 20, 30, 999], "升序 + null 键行尾部");
    }

    #[test]
    fn single_block_window_skips_sort() {
        let rows = vec![v3_row(30, 1), v3_row(10, 2)];
        let refs: Vec<(i64, &[u8])> = rows.iter().map(|(k, p)| (*k, p.as_slice())).collect();
        assert!(sort_rows_by_cluster_key(&refs, 0, &col_kinds_i64_first(), false, 1024).is_none());
    }

    #[test]
    fn str_column_before_key_aborts() {
        use super::super::pax_table_write::ColKind;
        let kinds = vec![ColKind::Str, ColKind::I64];
        let rows = vec![v3_row(1, 1), v3_row(2, 2), v3_row(3, 3)];
        let refs: Vec<(i64, &[u8])> = rows.iter().map(|(k, p)| (*k, p.as_slice())).collect();
        assert!(sort_rows_by_cluster_key(&refs, 1, &kinds, false, 1).is_none());
    }

    #[test]
    fn v2_xor_roundtrip_via_extract() {
        // V2 I64：tag 0x02 + XOR 编码，与 decode_slow_i64 镜像
        let val = -42i64;
        let enc = (val as u64) ^ 0x8000_0000_0000_0000;
        let mut payload = Vec::new();
        payload.extend_from_slice(&1u64.to_le_bytes()); // 全 present
        payload.push(0x02);
        payload.extend_from_slice(&enc.to_le_bytes());
        let sk = extract_sort_key(
            &payload,
            0,
            &[super::super::pax_table_write::ColKind::I64],
            true,
        );
        assert_eq!(sk, Some(SortKey::from_i64(val)));
    }
}
