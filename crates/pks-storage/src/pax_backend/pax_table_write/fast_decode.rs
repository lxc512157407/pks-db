use super::*;
impl super::PaxTable {
    /// 快路径：全字段 present + 全定长 → unsafe 裸读（build_block_from_raw 辅助）
    /// 返回 true 表示已处理该行（调用方应 continue），false 表示降级 slow path。
    /// 复杂度来自 8 参数的列解码分发（tag_off/plen/null_bitmaps/accs 强关联）。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn try_fast_path_decode(
        payload: &[u8],
        pos: &mut usize,
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        row_idx: usize,
        col_kinds: &[ColKind],
        max_fields: usize,
        tagged: bool,
    ) -> bool {
        let tag_off = if tagged { 1 } else { 0 };
        let expected_payload_len: usize = 8
            + (0..max_fields)
                .map(|fi| match col_kinds[fi] {
                    ColKind::I64 => tag_off + 8,
                    ColKind::F64 => tag_off + 8,
                    ColKind::Bool => tag_off + 1,
                    ColKind::Str => unreachable!(),
                })
                .sum::<usize>();
        if payload.len() < expected_payload_len {
            return false; // 降级 slow path
        }
        let plen = payload.len();
        for (field_idx, &kind) in col_kinds.iter().enumerate().take(max_fields) {
            match kind {
                ColKind::I64 => Self::fast_decode_i64(
                    payload,
                    pos,
                    accs,
                    null_bitmaps,
                    row_idx,
                    field_idx,
                    tag_off,
                    plen,
                ),
                ColKind::F64 => Self::fast_decode_f64(
                    payload,
                    pos,
                    accs,
                    null_bitmaps,
                    row_idx,
                    field_idx,
                    tag_off,
                    plen,
                ),
                ColKind::Bool => Self::fast_decode_bool(
                    payload,
                    pos,
                    accs,
                    null_bitmaps,
                    row_idx,
                    field_idx,
                    tag_off,
                    plen,
                ),
                ColKind::Str => unreachable!(),
            }
        }
        true
    }

    /// 快路径 I64 解码（try_fast_path_decode 辅助）
    /// V2(tag_off=1): [tag 0x02][8B XOR 编码] → XOR 0x8000000000000000 解码
    /// V3(tag_off=0): [8B raw LE] → 直读
    /// 8 参数均为列解码的强关联状态（accs/null_bitmaps/pos），不打包。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fast_decode_i64(
        payload: &[u8],
        pos: &mut usize,
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        row_idx: usize,
        field_idx: usize,
        tag_off: usize,
        plen: usize,
    ) {
        let field_sz = tag_off + 8;
        if *pos + field_sz <= plen {
            let encoded =
                // SAFETY: 进入此分支已满足 `*pos + field_sz <= plen`，而 `field_sz = tag_off + 8`，
                // 故从 `payload.as_ptr().add(*pos + tag_off)` 读 8 字节（u64）不越界；
                // `read_unaligned` 容忍 `pos + tag_off` 可能未对齐的偏移。
                unsafe { (payload.as_ptr().add(*pos + tag_off) as *const u64).read_unaligned() };
            // V2: XOR 解码; V3: raw LE 直读
            let val = if tag_off == 1 {
                (encoded ^ 0x8000000000000000) as i64
            } else {
                encoded as i64
            };
            if let ColAcc::I64(a, min_v, max_v) = &mut accs[field_idx] {
                a.push(val);
                if val < *min_v {
                    *min_v = val;
                }
                if val > *max_v {
                    *max_v = val;
                }
            }
            *pos += field_sz;
        } else {
            null_bitmaps[field_idx][row_idx] = true;
            if let ColAcc::I64(a, _, _) = &mut accs[field_idx] {
                a.push(0);
            }
        }
    }

    /// 快路径 F64 解码（try_fast_path_decode 辅助）
    /// V2(tag_off=1): [tag 0x04][8B sign-flip 编码] → XOR sign-flip 解码
    /// V3(tag_off=0): [8B raw IEEE 754] → 直读
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fast_decode_f64(
        payload: &[u8],
        pos: &mut usize,
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        row_idx: usize,
        field_idx: usize,
        tag_off: usize,
        plen: usize,
    ) {
        let field_sz = tag_off + 8;
        if *pos + field_sz <= plen {
            let raw =
                // SAFETY: 进入此分支已满足 `*pos + field_sz <= plen`，而 `field_sz = tag_off + 8`，
                // 故从 `payload.as_ptr().add(*pos + tag_off)` 读 8 字节（u64）不越界；
                // `read_unaligned` 容忍 `pos + tag_off` 可能未对齐的偏移。
                unsafe { (payload.as_ptr().add(*pos + tag_off) as *const u64).read_unaligned() };
            // V2: XOR sign-flip; V3: raw IEEE 754 bits
            let val = if tag_off == 1 {
                let bits = raw ^ (((raw >> 63).wrapping_sub(1)) | 0x8000000000000000);
                f64::from_bits(bits)
            } else {
                f64::from_bits(raw)
            };
            if let ColAcc::F64(a, min_v, max_v) = &mut accs[field_idx] {
                a.push(val);
                if val < *min_v {
                    *min_v = val;
                }
                if val > *max_v {
                    *max_v = val;
                }
            }
            *pos += field_sz;
        } else {
            null_bitmaps[field_idx][row_idx] = true;
            if let ColAcc::F64(a, _, _) = &mut accs[field_idx] {
                a.push(0.0);
            }
        }
    }

    /// 快路径 Bool 解码（try_fast_path_decode 辅助）
    /// V2(tag_off=1): [tag 0x01][1B value] → skip tag + read 1B
    /// V3(tag_off=0): [1B raw] → 直读
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn fast_decode_bool(
        payload: &[u8],
        pos: &mut usize,
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        row_idx: usize,
        field_idx: usize,
        tag_off: usize,
        plen: usize,
    ) {
        let field_sz = tag_off + 1;
        if *pos + field_sz <= plen {
            if let ColAcc::Bool(a) = &mut accs[field_idx] {
                a.push(payload[*pos + tag_off] != 0);
            }
            *pos += field_sz;
        } else {
            null_bitmaps[field_idx][row_idx] = true;
            if let ColAcc::Bool(a) = &mut accs[field_idx] {
                a.push(false);
            }
        }
    }
}
