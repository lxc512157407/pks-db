use super::*;
impl ColumnFrame {
    pub(crate) fn decode_fixed(data: &[u8], phys: u8, flags: u8, count: u32) -> PaxResult<DecodedColumn> {
        if data.is_empty() { return Err(PaxError::UnexpectedEof { context: "fixed width" }); }
        let width = data[0] as usize;
        // width 字段与 phys 名义宽度一致性（DEC128 特例：数据区首 1B scale 前缀，width 仍 = 16）
        if Some(width as u8) != phys_width(phys) {
            return Err(PaxError::FormatViolation(format!(
                "v4-fixed width {} != phys {} nominal width {:?}",
                width, phys, phys_width(phys))));
        }
        let mut pos = 1usize;
        let has_validity = flags & FLAG_HAS_VALIDITY != 0;
        let validity = if has_validity {
            let len = (count as usize + 7) / 8;
            if pos + len > data.len() { return Err(PaxError::UnexpectedEof { context: "validity" }); }
            let v = data[pos..pos + len].to_vec();
            pos += len;
            Some(v)
        } else { None };

        let expected_bytes = count as usize * width;
        if pos + expected_bytes > data.len() { return Err(PaxError::UnexpectedEof { context: "fixed data" }); }

        // 16B/32B 定宽（DEC128/UUID/IPv6/POINT/RECT）：原始字节输出；
        // DEC128 特例（附录 C PHYS 9）：数据区首 1B scale 前置，值 16B i128
        if width >= 16 {
            if phys == PHYS_DEC128 {
                // scale 前置【新旧格式歧义消解】（与 pks-storage 读臂同款）：
                // 存量迁移文件为无 scale 旧格式，flen 字节账目唯一可判——
                // 两解释的 zone_map 尾段尺寸恰差 1，{1,41} 无相邻对 → 至多一个
                // 合法。legacy 帧帧内无 scale，落 0（scale 权威在 schema 层）。
                let vals_len = count as usize * 16;
                let zm_new = data.len().saturating_sub(pos + 1 + vals_len);
                let zm_old = data.len().saturating_sub(pos + vals_len);
                let ok = |z: usize| z == 1 || z == 41;
                let (scale, scale_skip): (u8, usize) = if ok(zm_new) && !ok(zm_old) {
                    let s = data[pos];
                    if s > 38 { return Err(PaxError::FormatViolation(format!("DEC128 scale {} > 38", s))); }
                    (s, 1)
                } else if ok(zm_old) && !ok(zm_new) {
                    (0, 0)
                } else {
                    return Err(PaxError::FormatViolation(pks_common::i18n::msg(
                        "DEC128 frame-tail accounting illegal under both interpretations (zm_new={0}, zm_old={1}) - frame corrupted",
                        &[&zm_new.to_string(), &zm_old.to_string()],
                    )));
                };
                pos += scale_skip;
                let vbytes = vals_len;
                if pos + vbytes > data.len() { return Err(PaxError::UnexpectedEof { context: "dec128 values" }); }
                let mut values: Vec<Option<i128>> = Vec::with_capacity(count as usize);
                for i in 0..count as usize {
                    let is_null = has_validity && (validity.as_ref().unwrap()[i / 8] & (1 << (i % 8))) != 0;
                    values.push(if is_null { None } else {
                        Some(i128::from_le_bytes(data[pos + i * 16..pos + (i + 1) * 16].try_into().unwrap()))
                    });
                }
                return Ok(DecodedColumn::Decimal { scale, values });
            }
            let mut result: Vec<Option<Vec<u8>>> = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let is_null = has_validity && (validity.as_ref().unwrap()[i / 8] & (1 << (i % 8))) != 0;
                result.push(if is_null { None } else {
                    Some(data[pos + i * width..pos + (i + 1) * width].to_vec())
                });
            }
            return Ok(DecodedColumn::Bytes(result));
        }

        // 浮点 phys 先分流（F32/F64 的 IEEE 位模式保真——NaN payload roundtrip 依赖）
        if phys == PHYS_F64 {
            let mut result: Vec<Option<f64>> = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let is_null = has_validity && (validity.as_ref().unwrap()[i / 8] & (1 << (i % 8))) != 0;
                result.push(if is_null { None } else {
                    Some(f64::from_bits(u64::from_le_bytes(data[pos + i*8..pos + i*8 + 8].try_into().unwrap())))
                });
            }
            return Ok(DecodedColumn::F64(result));
        }
        if phys == PHYS_F32 {
            let mut result: Vec<Option<f32>> = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let is_null = has_validity && (validity.as_ref().unwrap()[i / 8] & (1 << (i % 8))) != 0;
                result.push(if is_null { None } else {
                    Some(f32::from_bits(u32::from_le_bytes(data[pos + i*4..pos + i*4 + 4].try_into().unwrap())))
                });
            }
            return Ok(DecodedColumn::F32(result));
        }
        if phys == PHYS_BOOL {
            let mut result: Vec<Option<bool>> = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let is_null = has_validity && (validity.as_ref().unwrap()[i / 8] & (1 << (i % 8))) != 0;
                result.push(if is_null { None } else { Some(data[pos + i] != 0) });
            }
            return Ok(DecodedColumn::Bool(result));
        }
        let mut result: Vec<Option<i64>> = Vec::with_capacity(count as usize);
        // 有符号 phys 符号扩展；无符号 phys 零扩展（位模式保真进 i64）
        let signed = matches!(phys, PHYS_I64 | PHYS_I32 | PHYS_I16 | PHYS_I8 | PHYS_I4);
        for i in 0..count as usize {
            let is_null = has_validity && (validity.as_ref().unwrap()[i / 8] & (1 << (i % 8))) != 0;
            if is_null {
                result.push(None);
            } else {
                let val = match (width, signed) {
                    (1, true) => data[pos + i] as i8 as i64,
                    (1, false) => data[pos + i] as i64,
                    (2, true) => i16::from_le_bytes(data[pos + i*2..pos + i*2 + 2].try_into().unwrap()) as i64,
                    (2, false) => u16::from_le_bytes(data[pos + i*2..pos + i*2 + 2].try_into().unwrap()) as i64,
                    (4, true) => i32::from_le_bytes(data[pos + i*4..pos + i*4 + 4].try_into().unwrap()) as i64,
                    (4, false) => u32::from_le_bytes(data[pos + i*4..pos + i*4 + 4].try_into().unwrap()) as i64,
                    (8, _) => i64::from_le_bytes(data[pos + i*8..pos + i*8 + 8].try_into().unwrap()),
                    _ => return Err(PaxError::FormatViolation(format!("invalid fixed width {}", width))),
                };
                result.push(Some(val));
            }
        }
        Ok(DecodedColumn::I64(result))
    }

    pub(crate) fn decode_var(data: &[u8], phys: u8, flags: u8, count: u32) -> PaxResult<DecodedColumn> {
        // VAR zstd 扩展位（BATCH-13 存储层扩展）：声明式拒绝（见 PaxError::VarZstdUnsupported）
        if flags & crate::constants::FLAG_VAR_ZSTD != 0 {
            return Err(PaxError::VarZstdUnsupported);
        }
        // offsets（spec §4.3.0b/§4.3.4 统一口径）：[base: u32] + varint × data_count
        // → data_count+1 个 offset，值 i = bytes[offsets[i]..offsets[i+1]]
        if data.len() < 4 { return Err(PaxError::UnexpectedEof { context: "var offsets base" }); }
        let base = u32::from_le_bytes(data[0..4].try_into().unwrap());
        let mut pos = 4usize;
        let mut offsets = Vec::with_capacity(count as usize + 1);
        offsets.push(base);
        for _ in 0..count {
            let (delta, used) = crate::varint_u32_from_slice(&data[pos..])
                .map_err(|_| PaxError::UnexpectedEof { context: "var offsets delta" })?;
            pos += used;
            let next = offsets.last().unwrap().checked_add(delta)
                .ok_or_else(|| PaxError::VarintOverflow)?;
            offsets.push(next);
        }

        let has_validity = flags & FLAG_HAS_VALIDITY != 0;
        if has_validity {
            let vlen = (count as usize + 7) / 8;
            if pos + vlen > data.len() { return Err(PaxError::UnexpectedEof { context: "var validity" }); }
            pos += vlen;
        }
        let validity = if has_validity {
            let vlen = (count as usize + 7) / 8;
            Some(&data[pos - vlen..pos])
        } else { None };

        // bytes 载荷：总长 = offsets.last()（最后一个 offset = 总字节数）
        let total = *offsets.last().ok_or_else(|| PaxError::UnexpectedEof { context: "var offsets empty" })? as usize;
        if pos + total > data.len() { return Err(PaxError::UnexpectedEof { context: "var bytes payload" }); }
        let payload = &data[pos..pos + total];

        let mut result: Vec<Option<String>> = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            let is_null = validity.map_or(false, |v| v[i / 8] & (1 << (i % 8)) != 0);
            if is_null {
                result.push(None);
            } else {
                let s = &payload[offsets[i] as usize..offsets[i + 1] as usize];
                result.push(Some(String::from_utf8_lossy(s).to_string()));
            }
        }
        match phys {
            PHYS_BYTES => {
                // BYTES 原始字节输出（不 lossy）
                let mut raw: Vec<Option<Vec<u8>>> = Vec::with_capacity(count as usize);
                for i in 0..count as usize {
                    let is_null = validity.map_or(false, |v| v[i / 8] & (1 << (i % 8)) != 0);
                    raw.push(if is_null { None } else {
                        Some(payload[offsets[i] as usize..offsets[i + 1] as usize].to_vec())
                    });
                }
                Ok(DecodedColumn::Bytes(raw))
            }
            _ => Ok(DecodedColumn::Str(result)), // STR/JSON 文本
        }
    }

    pub(crate) fn decode_forbp(data: &[u8], phys: u8, flags: u8, count: u32) -> PaxResult<DecodedColumn> {
        // base（phys 名义宽度 LE，最大 16B u128——DEC128×forbp v1.13 放开后
        // base 突破 u64，修复 shift overflow）+ bit_width(1) + validity? + packed
        let base_w = phys_width(phys).ok_or_else(|| PaxError::FormatViolation(format!(
            "forbp phys {} has no nominal width", phys)))? as usize;
        if data.len() < base_w + 1 { return Err(PaxError::UnexpectedEof { context: "forbp base" }); }
        let mut base: u128 = 0;
        for (i, &b) in data[..base_w].iter().enumerate() {
            base |= (b as u128) << (8 * i);
        }
        let bit_width = data[base_w];
        if bit_width as usize > base_w * 8 {
            return Err(PaxError::FormatViolation(format!(
                "forbp bit_width {} exceeds phys width {} bits", bit_width, base_w * 8)));
        }
        let mut pos = base_w + 1;

        let has_validity = flags & FLAG_HAS_VALIDITY != 0;
        let vlen_c = if has_validity { (count as usize + 7) / 8 } else { 0 };
        let packed_len_c = (count as usize * bit_width as usize + 7) / 8;

        // DEC128×forbp scale 前置【新旧格式歧义消解】（与 pks-storage 读臂同款）：
        // 存量迁移文件为无 scale 旧格式——flen 字节账目唯一可判，两解释的
        // zone_map 尾段尺寸恰差 1，{1,41} 无相邻对 → 至多一个合法。
        // legacy 帧帧内无 scale，落 0（scale 权威在 schema 层，P2x 回填）。
        let (dec_scale, scale_skip): (u8, usize) = if phys == PHYS_DEC128 {
            let zm_new = data.len().saturating_sub(pos + 1 + vlen_c + packed_len_c);
            let zm_old = data.len().saturating_sub(pos + vlen_c + packed_len_c);
            let ok = |z: usize| z == 1 || z == 41;
            if ok(zm_new) && !ok(zm_old) {
                let s = data[pos];
                if s > 38 { return Err(PaxError::FormatViolation(format!("DEC128 scale {} > 38", s))); }
                (s, 1)
            } else if ok(zm_old) && !ok(zm_new) {
                (0, 0)
            } else {
                return Err(PaxError::FormatViolation(pks_common::i18n::msg(
                    "DEC128 forbp frame-tail accounting illegal under both interpretations (zm_new={0}, zm_old={1}) - frame corrupted",
                    &[&zm_new.to_string(), &zm_old.to_string()],
                )));
            }
        } else { (0, 0) };
        pos += scale_skip;

        let vbitmap = if has_validity {
            if pos + vlen_c > data.len() { return Err(PaxError::UnexpectedEof { context: "forbp validity" }); }
            let v = data[pos..pos + vlen_c].to_vec();
            pos += vlen_c;
            Some(v)
        } else { None };

        // packed 位流：每值低 bit_width 位，LSB-first 跨字节连续，总长 ⌈n×bw/8⌉
        let packed_len = packed_len_c;
        if pos + packed_len > data.len() { return Err(PaxError::UnexpectedEof { context: "forbp packed" }); }
        let mut br = BitReader::new(&data[pos..pos + packed_len]);

        let is_null = |i: usize| vbitmap.as_ref().map_or(false, |v| v[i / 8] & (1 << (i % 8)) != 0);
        // DEC128（16B base）：值 = base+delta 为 128 位补码位模式 → Decimal
        //（scale 帧内不携带——DEC128×forbp 的 scale 由 schema 层承载，P2x 回填，
        //  v1.13 勘误注；与 fixed 帧的帧内 scale 槽不同）
        if base_w == 16 {
            let mut values: Vec<Option<i128>> = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                if is_null(i) { values.push(None); continue; }
                let d = if bit_width == 0 { 0u128 } else { br.read_bits(bit_width)? as u128 };
                values.push(Some(base.wrapping_add(d) as i128));
            }
            return Ok(DecodedColumn::Decimal { scale: dec_scale, values });
        }
        let mut result: Vec<Option<i64>> = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            if is_null(i) { result.push(None); continue; }
            let d = if bit_width == 0 { 0u64 } else { br.read_bits(bit_width)? };
            result.push(Some((base as u64).wrapping_add(d) as i64));
        }
        Ok(DecodedColumn::I64(result))
    }
}
