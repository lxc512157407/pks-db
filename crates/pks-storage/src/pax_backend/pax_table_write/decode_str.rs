use super::*;
impl super::PaxTable {
    /// 慢路径 Str 解码（decode_slow_path_field 辅助）
    /// V3(!tagged): [4B len][raw bytes] → 直读
    /// V2(tagged): 回退 CompactValue（String/SmallStr/Json）
    pub(crate) fn decode_slow_str(
        payload: &[u8],
        pos: &mut usize,
        accs: &mut [ColAcc],
        null_bitmaps: &mut [Vec<bool>],
        row_idx: usize,
        field_idx: usize,
        tagged: bool,
    ) {
        use pks_common::binary_codec::decode_value_from_bytes;
        let acc = if let ColAcc::Str(a) = &mut accs[field_idx] {
            a
        } else {
            return; // 类型不匹配时静默跳过（编码错误无法恢复）
        };
        if !tagged {
            if let Some(len) = payload
                .get(*pos..*pos + 4)
                .and_then(|s| s.try_into().ok())
                .map(u32::from_le_bytes)
                .map(|l| l as usize)
            {
                *pos += 4;
                if let Some(bytes) = payload.get(*pos..*pos + len) {
                    acc.push(bytes);
                    *pos += len;
                } else {
                    if let Some(nb) = null_bitmaps
                        .get_mut(field_idx)
                        .and_then(|nb| nb.get_mut(row_idx))
                    {
                        *nb = true;
                    }
                    acc.push(&[]);
                }
            } else {
                if let Some(nb) = null_bitmaps
                    .get_mut(field_idx)
                    .and_then(|nb| nb.get_mut(row_idx))
                {
                    *nb = true;
                }
                acc.push(&[]);
            }
        } else if *pos < payload.len() {
            let (cv, sz) = payload
                .get(*pos..)
                .and_then(decode_value_from_bytes)
                .unwrap_or((CompactValue::Null, 0));
            *pos += sz;
            match cv {
                CompactValue::String(s) => acc.push_string(s),
                CompactValue::SmallStr(s) => acc.push(s.as_str().as_bytes()),
                CompactValue::Json(val) => acc.push_string(val.to_string()),
                _ => {
                    if let Some(nb) = null_bitmaps
                        .get_mut(field_idx)
                        .and_then(|nb| nb.get_mut(row_idx))
                    {
                        *nb = true;
                    }
                    acc.push(&[]);
                }
            }
        } else {
            if let Some(nb) = null_bitmaps
                .get_mut(field_idx)
                .and_then(|nb| nb.get_mut(row_idx))
            {
                *nb = true;
            }
            acc.push(&[]);
        }
    }
}
