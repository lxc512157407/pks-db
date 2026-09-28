use super::*;
impl super::PaxTable {
    /// 慢路径：逐字段解码（有 null 或变长列），build_block_from_raw 辅助
    /// 复杂度来自 7 参数的字段级解码分发。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn decode_slow_path_field(
        payload: &[u8],
        pos: &mut usize,
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        row_idx: usize,
        field_idx: usize,
        kind: ColKind,
        tagged: bool,
    ) {
        match kind {
            ColKind::I64 => {
                Self::decode_slow_i64(payload, pos, accs, null_bitmaps, row_idx, field_idx, tagged)
            }
            ColKind::F64 => {
                Self::decode_slow_f64(payload, pos, accs, null_bitmaps, row_idx, field_idx, tagged)
            }
            ColKind::Bool => {
                Self::decode_slow_bool(payload, pos, accs, null_bitmaps, row_idx, field_idx, tagged)
            }
            ColKind::Str => {
                Self::decode_slow_str(payload, pos, accs, null_bitmaps, row_idx, field_idx, tagged)
            }
        }
    }

    /// 慢路径 I64 解码（decode_slow_path_field 辅助）
    /// V3(!tagged): [8B raw LE] → 直读
    /// V2(tagged): [tag 0x02][8B XOR 编码] → XOR 0x8000000000000000 解码; 否则回退 CompactValue
    pub(crate) fn decode_slow_i64(
        payload: &[u8],
        pos: &mut usize,
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        row_idx: usize,
        field_idx: usize,
        tagged: bool,
    ) {
        let (acc, min_v, max_v) = if let ColAcc::I64(a, min_v, max_v) = &mut accs[field_idx] {
            (a, min_v, max_v)
        } else {
            unreachable!()
        };
        if !tagged {
            // V3: raw LE 直读，8B
            if let Some(val) = payload
                .get(*pos..*pos + 8)
                .and_then(|s| s.try_into().ok())
                .map(i64::from_le_bytes)
            {
                acc.push(val);
                if val < *min_v {
                    *min_v = val;
                }
                if val > *max_v {
                    *max_v = val;
                }
                *pos += 8;
            } else {
                if let Some(nb) = null_bitmaps
                    .get_mut(field_idx)
                    .and_then(|nb| nb.get_mut(row_idx))
                {
                    *nb = true;
                }
                acc.push(0);
            }
        } else if payload.get(*pos).is_some_and(|&t| t == 0x02) && *pos + 9 <= payload.len() {
            // V2: tag 0x02 + 8B XOR 编码
            let encoded = payload
                .get(*pos + 1..*pos + 9)
                .and_then(|s| s.try_into().ok())
                .map(u64::from_le_bytes)
                .unwrap_or(0);
            let val = (encoded ^ 0x8000000000000000) as i64;
            acc.push(val);
            if val < *min_v {
                *min_v = val;
            }
            if val > *max_v {
                *max_v = val;
            }
            *pos += 9;
        } else if *pos < payload.len() {
            Self::decode_i64_from_compact(
                payload,
                pos,
                acc,
                min_v,
                max_v,
                null_bitmaps,
                field_idx,
                row_idx,
            );
        } else {
            if let Some(nb) = null_bitmaps
                .get_mut(field_idx)
                .and_then(|nb| nb.get_mut(row_idx))
            {
                *nb = true;
            }
            acc.push(0);
        }
    }

    /// CompactValue 回退解码 i64（decode_slow_i64 辅助）
    /// 复杂度来自 8 参数的 CompactValue 解析分发。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn decode_i64_from_compact(
        payload: &[u8],
        pos: &mut usize,
        acc: &mut Vec<i64>,
        min_v: &mut i64,
        max_v: &mut i64,
        null_bitmaps: &mut [Vec<bool>],
        field_idx: usize,
        row_idx: usize,
    ) {
        let (cv, sz) = payload
            .get(*pos..)
            .and_then(pks_common::binary_codec::decode_value_from_bytes)
            .unwrap_or((CompactValue::Null, 0));
        *pos += sz;
        let val = match cv {
            CompactValue::I64(x) => x,
            CompactValue::U64(x) => x as i64,
            CompactValue::F64(x) => x as i64,
            _ => {
                if let Some(nb) = null_bitmaps
                    .get_mut(field_idx)
                    .and_then(|nb| nb.get_mut(row_idx))
                {
                    *nb = true;
                }
                0
            }
        };
        acc.push(val);
        if val < *min_v {
            *min_v = val;
        }
        if val > *max_v {
            *max_v = val;
        }
    }

    /// 慢路径 F64 解码（decode_slow_path_field 辅助）
    /// V3(!tagged): [8B raw IEEE 754] → 直读
    /// V2(tagged): [tag 0x04][8B sign-flip 编码] → XOR sign-flip 解码; 否则回退 CompactValue
    /// 复杂度来自 7 参数的多路径解码分发。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn decode_slow_f64(
        payload: &[u8],
        pos: &mut usize,
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        row_idx: usize,
        field_idx: usize,
        tagged: bool,
    ) {
        let (acc, min_v, max_v) = if let ColAcc::F64(a, min_v, max_v) = &mut accs[field_idx] {
            (a, min_v, max_v)
        } else {
            unreachable!()
        };
        if !tagged {
            // V3: raw IEEE 754 bits，8B
            if let Some(val) = payload
                .get(*pos..*pos + 8)
                .and_then(|s| s.try_into().ok())
                .map(f64::from_le_bytes)
            {
                acc.push(val);
                if val < *min_v {
                    *min_v = val;
                }
                if val > *max_v {
                    *max_v = val;
                }
                *pos += 8;
            } else {
                if let Some(nb) = null_bitmaps
                    .get_mut(field_idx)
                    .and_then(|nb| nb.get_mut(row_idx))
                {
                    *nb = true;
                }
                acc.push(0.0);
            }
        } else if payload.get(*pos).is_some_and(|&t| t == 0x04) && *pos + 9 <= payload.len() {
            // V2: tag 0x04 + 8B sign-flip 编码
            let signed_bits = payload
                .get(*pos + 1..*pos + 9)
                .and_then(|s| s.try_into().ok())
                .map(u64::from_le_bytes)
                .unwrap_or(0);
            let bits = signed_bits ^ (((signed_bits >> 63).wrapping_sub(1)) | 0x8000000000000000);
            let val = f64::from_bits(bits);
            acc.push(val);
            if val < *min_v {
                *min_v = val;
            }
            if val > *max_v {
                *max_v = val;
            }
            *pos += 9;
        } else if *pos < payload.len() {
            Self::decode_f64_from_compact(
                payload,
                pos,
                acc,
                min_v,
                max_v,
                null_bitmaps,
                field_idx,
                row_idx,
            );
        } else {
            if let Some(nb) = null_bitmaps
                .get_mut(field_idx)
                .and_then(|nb| nb.get_mut(row_idx))
            {
                *nb = true;
            }
            acc.push(0.0);
        }
    }

    /// CompactValue 回退解码 f64（decode_slow_f64 辅助）
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn decode_f64_from_compact(
        payload: &[u8],
        pos: &mut usize,
        acc: &mut Vec<f64>,
        min_v: &mut f64,
        max_v: &mut f64,
        null_bitmaps: &mut [Vec<bool>],
        field_idx: usize,
        row_idx: usize,
    ) {
        let (cv, sz) = payload
            .get(*pos..)
            .and_then(pks_common::binary_codec::decode_value_from_bytes)
            .unwrap_or((CompactValue::Null, 0));
        *pos += sz;
        let val = match cv {
            CompactValue::F64(x) => x,
            CompactValue::I64(x) => x as f64,
            CompactValue::U64(x) => x as f64,
            _ => {
                if let Some(nb) = null_bitmaps
                    .get_mut(field_idx)
                    .and_then(|nb| nb.get_mut(row_idx))
                {
                    *nb = true;
                }
                0.0
            }
        };
        acc.push(val);
        if val < *min_v {
            *min_v = val;
        }
        if val > *max_v {
            *max_v = val;
        }
    }

    /// 慢路径 Bool 解码（decode_slow_path_field 辅助）
    /// V3(!tagged): [1B raw] → 直读
    /// V2(tagged): [tag 0x01][1B value]; 否则回退 CompactValue
    pub(crate) fn decode_slow_bool(
        payload: &[u8],
        pos: &mut usize,
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        row_idx: usize,
        field_idx: usize,
        tagged: bool,
    ) {
        use pks_common::binary_codec::decode_value_from_bytes;
        let acc = if let ColAcc::Bool(a) = &mut accs[field_idx] {
            a
        } else {
            return; // 类型不匹配时静默跳过（编码错误无法恢复）
        };
        if !tagged {
            if let Some(&b) = payload.get(*pos) {
                acc.push(b != 0);
                *pos += 1;
            } else {
                if let Some(nb) = null_bitmaps
                    .get_mut(field_idx)
                    .and_then(|nb| nb.get_mut(row_idx))
                {
                    *nb = true;
                }
                acc.push(false);
            }
        } else if payload.get(*pos).is_some_and(|&t| t == 0x01) && *pos + 2 <= payload.len() {
            // V2: tag 0x01 + 1B value
            if let Some(&b) = payload.get(*pos + 1) {
                acc.push(b != 0);
                *pos += 2;
            } else {
                if let Some(nb) = null_bitmaps
                    .get_mut(field_idx)
                    .and_then(|nb| nb.get_mut(row_idx))
                {
                    *nb = true;
                }
                acc.push(false);
            }
        } else if *pos < payload.len() {
            let (cv, sz) = payload
                .get(*pos..)
                .and_then(decode_value_from_bytes)
                .unwrap_or((CompactValue::Null, 0));
            *pos += sz;
            match cv {
                CompactValue::Bool(b) => acc.push(b),
                _ => {
                    if let Some(nb) = null_bitmaps
                        .get_mut(field_idx)
                        .and_then(|nb| nb.get_mut(row_idx))
                    {
                        *nb = true;
                    }
                    acc.push(false);
                }
            }
        } else {
            if let Some(nb) = null_bitmaps
                .get_mut(field_idx)
                .and_then(|nb| nb.get_mut(row_idx))
            {
                *nb = true;
            }
            acc.push(false);
        }
    }
}
