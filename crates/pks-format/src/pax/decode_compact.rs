use super::*;
impl ColumnFrame {
    pub(crate) fn decode_dict(data: &[u8], flags: u8, count: u32) -> PaxResult<DecodedColumn> {
        // codebook: distinct(4B) + entries...
        if data.len() < 4 { return Err(PaxError::UnexpectedEof { context: "dict distinct" }); }
        let distinct = u32::from_le_bytes(data[0..4].try_into().unwrap());
        let mut pos = 4usize;
        let mut symbols: Vec<String> = Vec::new();
        for _ in 0..distinct {
            if pos + 1 > data.len() { return Err(PaxError::UnexpectedEof { context: "dict codebook entry" }); }
            let len = data[pos] as usize; pos += 1;
            if pos + len > data.len() { return Err(PaxError::UnexpectedEof { context: "dict codebook bytes" }); }
            let sym = String::from_utf8(data[pos..pos+len].to_vec())
                .map_err(|_| PaxError::InvalidUtf8 { context: "dict symbol" })?;
            symbols.push(sym);
            pos += len;
        }

        let has_validity = flags & FLAG_HAS_VALIDITY != 0;
        if has_validity {
            pos += (count as usize + 7) / 8;
        }

        // codes width: distinct≤256→u8, ≤65536→u16, else u32
        let code_width = if distinct <= 256 { 1 } else if distinct <= 65536 { 2 } else { 4 };
        let codes_len = count as usize * code_width;
        if pos + codes_len > data.len() { return Err(PaxError::UnexpectedEof { context: "dict codes" }); }

        let mut result: Vec<Option<String>> = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            let code = match code_width {
                1 => data[pos + i] as u32,
                2 => u16::from_le_bytes(data[pos + i*2..pos + i*2 + 2].try_into().unwrap()) as u32,
                _ => u32::from_le_bytes(data[pos + i*4..pos + i*4 + 4].try_into().unwrap()),
            };
            if code == 0 {
                result.push(None);
            } else if code as usize - 1 < symbols.len() {
                result.push(Some(symbols[(code - 1) as usize].clone()));
            } else {
                result.push(None); // Invalid code
            }
        }
        Ok(DecodedColumn::Str(result))
    }

    /// FLOAT_XOR 解码 —— 逐值解码，非跳过
    ///
    /// 演练发现：xorpacked 位流必须逐值解析，不能按 frame_len 反推跳过。
    /// 每个值 = [前导零计数(leading_width 位)][meaningful 长(6 位)][meaningful bits]。
    /// 0 值特殊码：前导零全 1 + meaningful 长 0 → value = prev。
    pub(crate) fn decode_float_xor(data: &[u8], phys: u8, flags: u8, count: u32) -> PaxResult<DecodedColumn> {
        if data.is_empty() { return Err(PaxError::UnexpectedEof { context: "float_xor base" }); }
        let width = if phys == PHYS_F64 { 8 } else { 4 };
        let base = if width == 8 {
            f64::from_le_bytes(data[0..8].try_into().unwrap())
        } else {
            f32::from_le_bytes(data[0..4].try_into().unwrap()) as f64
        };
        let leading_width = data[width];
        // 演练发现 F8：spec 未写死 leading_width 值域——按最严解释：
        // f64 ≤63 / f32 ≤31（前导零上限）；=0 且 count>1 非法（无位可存计数）
        let max_lw: u8 = if width == 8 { 63 } else { 31 };
        if leading_width > max_lw || (leading_width == 0 && count > 1) {
            return Err(PaxError::FormatViolation(format!(
                "FLOAT_XOR leading_width {} invalid (max {} for {}B floats, 0 only when single value)",
                leading_width, max_lw, width)));
        }
        let mut pos = width + 1usize;

        let has_validity = flags & FLAG_HAS_VALIDITY != 0;
        if has_validity {
            let vlen = (count as usize + 7) / 8;
            if pos + vlen > data.len() { return Err(PaxError::UnexpectedEof { context: "float_xor validity" }); }
            // 跳过 validity，读 xorpacked
            pos += vlen;
        }

        // xorpacked 区域：逐值解码
        let xorpacked = &data[pos..];
        let mut br = BitReader::new(xorpacked);
        let mut result: Vec<Option<f64>> = Vec::with_capacity(count as usize);
        let mut prev = base;

        // 第一值已在 base 中
        result.push(Some(base));

        // 其余 n-1 值
        for _ in 1..count as usize {
            let lz = br.read_bits(leading_width)? as u64;
            let mlen = br.read_bits(6)? as u64;
            let all_ones = (1u64 << leading_width) - 1;

            let value = if lz == all_ones && mlen == 0 {
                prev // XOR=0，复位前值
            } else {
                let meaningful = br.read_bits(mlen as u8)?;
                // F32 帧 XOR 域是 32 位宽——prev 的 f64 位模式（含数值转换引入的
                // 双宽形态）必须先回到 32 位帧域再 XOR（batch-2 跨实现对拍实证：
                // f32 位流经 f64 中转后 lz/ml 语义漂移，逐位不相等）
                let total_bits = (if width == 8 { 64u64 } else { 32u64 })
                    .saturating_sub(lz)
                    .saturating_sub(mlen);
                let xor_val = meaningful << total_bits;
                let prev_bits = if width == 8 {
                    prev.to_bits()
                } else {
                    (prev as f32).to_bits() as u64
                };
                let new_bits = prev_bits ^ xor_val;
                // 位重解释必须 from_bits——`as f64` 是数值转换，会毁掉 NaN payload（演练抓到的真 bug）
                let new = if width == 8 {
                    f64::from_bits(new_bits)
                } else {
                    f32::from_bits(new_bits as u32) as f64
                };
                prev = new;
                new
            };
            result.push(Some(value));
        }

        Ok(DecodedColumn::F64(result))
    }

    /// FSST 解码 —— ref_stream 必须逐引用解析（演练发现 F-FSST：不能假设长度 = data_count）
    pub(crate) fn decode_fsst(data: &[u8], count: u32) -> PaxResult<DecodedColumn> {
        if data.is_empty() { return Err(PaxError::UnexpectedEof { context: "fsst sym_count" }); }
        let sym_count = data[0];
        if sym_count > 254 {
            return Err(PaxError::FsstSymCountExceeded { sym_count });
        }
        let mut pos = 1usize;

        // 解析符号表
        let mut symbols: Vec<Vec<u8>> = Vec::new();
        for _ in 0..sym_count {
            if pos >= data.len() { return Err(PaxError::UnexpectedEof { context: "fsst sym_len" }); }
            let len = data[pos]; pos += 1;
            if len == 0 || len > 8 {
                return Err(PaxError::FsstSymLenInvalid { sym_len: len });
            }
            if pos + len as usize > data.len() { return Err(PaxError::UnexpectedEof { context: "fsst sym_bytes" }); }
            symbols.push(data[pos..pos + len as usize].to_vec());
            pos += len as usize;
        }

        // ref_stream：逐引用解析（演练发现 F3：不能用定长 data_count 跳过——转义使流变长）
        let mut result: Vec<Option<String>> = Vec::with_capacity(count as usize);
        let mut decoded_count = 0usize;
        while decoded_count < count as usize && pos < data.len() {
            let b = data[pos]; pos += 1;
            let value_bytes: Vec<u8> = if b == 0xFF {
                // null 哨兵：直接置 null，不查符号表
                result.push(None);
                decoded_count += 1;
                continue;
            } else if b == 0x00 {
                // 转义：后跟 1 字节原文（v1.6 写死 FSST 论文语义）
                if pos >= data.len() { return Err(PaxError::UnexpectedEof { context: "fsst escape literal" }); }
                let literal = data[pos]; pos += 1;
                vec![literal]
            } else {
                // 符号引用：1-indexed，sym_i = 引用流索引 i
                let idx = b as usize;
                if idx == 0 || idx > symbols.len() {
                    return Err(PaxError::FormatViolation(format!(
                        "FSST ref 0x{:02x} out of symbol range 1..={}", b, symbols.len())));
                }
                symbols[idx - 1].clone()
            };
            let s = String::from_utf8(value_bytes)
                .map_err(|_| PaxError::InvalidUtf8 { context: "fsst value" })?;
            result.push(Some(s));
            decoded_count += 1;
        }
        if decoded_count < count as usize {
            return Err(PaxError::UnexpectedEof { context: "fsst ref_stream (fewer values than data_count)" });
        }
        Ok(DecodedColumn::Str(result))
    }
}
