use super::*;
impl ColumnFrame {
    pub(crate) fn decode_vector(data: &[u8], flags: u8, count: u32) -> PaxResult<DecodedColumn> {
        if data.len() < 3 { return Err(PaxError::UnexpectedEof { context: "vector dim/scalar" }); }
        let dim = u16::from_le_bytes(data[0..2].try_into().unwrap());
        let scalar = data[2];
        if scalar > 2 { return Err(PaxError::VectorScalarTypeInvalid { scalar_type: scalar }); }
        let mut pos = 3usize;

        // quant（仅 f8）：per-dim 8B——演练发现 F4：spec 未写死拆分，按 [scale:f32][zero_point:f32] 实现
        if scalar == 2 {
            let qlen = dim as usize * 8;
            if pos + qlen > data.len() { return Err(PaxError::UnexpectedEof { context: "vector quant" }); }
            pos += qlen;
        }

        let has_validity = flags & FLAG_HAS_VALIDITY != 0;
        let validity = if has_validity {
            let vlen = (count as usize + 7) / 8;
            if pos + vlen > data.len() { return Err(PaxError::UnexpectedEof { context: "vector validity" }); }
            let v = &data[pos..pos + vlen];
            pos += vlen;
            Some(v)
        } else { None };

        // payload：平铺向量数据，逐行物化
        let elem_size = match scalar { 0 => 4, 1 => 2, 2 => 1, _ => unreachable!() };
        let row_bytes = dim as usize * elem_size;
        let payload_len = count as usize * row_bytes;
        if pos + payload_len > data.len() { return Err(PaxError::UnexpectedEof { context: "vector payload" }); }
        let mut rows: Vec<Option<Vec<u8>>> = Vec::with_capacity(count as usize);
        for i in 0..count as usize {
            let is_null = validity.map_or(false, |v| v[i / 8] & (1 << (i % 8)) != 0);
            if is_null {
                rows.push(None);
            } else {
                rows.push(Some(data[pos + i * row_bytes..pos + (i + 1) * row_bytes].to_vec()));
            }
        }
        pos += payload_len;

        // ivf 可选节（flags.bit1）：k + centroids(k×dim×f32) + assignments(n×u16, 0xFFFF=null)
        let ivf = if flags & FLAG_HAS_IVF != 0 {
            if pos + 2 > data.len() { return Err(PaxError::UnexpectedEof { context: "vector ivf k" }); }
            let k = u16::from_le_bytes(data[pos..pos+2].try_into().unwrap());
            pos += 2;
            let cent_len = k as usize * dim as usize * 4;
            if pos + cent_len > data.len() { return Err(PaxError::UnexpectedEof { context: "vector centroids" }); }
            let mut centroids = Vec::with_capacity(k as usize * dim as usize);
            for j in 0..k as usize * dim as usize {
                let off = pos + j * 4;
                centroids.push(f32::from_le_bytes(data[off..off+4].try_into().unwrap()));
            }
            pos += cent_len;
            let a_len = count as usize * 2;
            if pos + a_len > data.len() { return Err(PaxError::UnexpectedEof { context: "vector assignments" }); }
            let mut assignments = Vec::with_capacity(count as usize);
            for i in 0..count as usize {
                let off = pos + i * 2;
                let a = u16::from_le_bytes(data[off..off+2].try_into().unwrap());
                assignments.push(if a == 0xFFFF { None } else { Some(a) });
            }
            pos += a_len;
            Some(Ivf { k, centroids, assignments })
        } else { None };

        let _ = pos;
        Ok(DecodedColumn::Vector { dim, scalar, data: rows, ivf })
    }

    /// 锚点⑦：嵌套帧解析 —— LIST/STRUCT 递归，深度计数
    ///
    /// LIST：[list_offsets: base+varint×n][validity?][子列帧×1][zone_map(恒 0)]
    /// STRUCT：[field_count][字段名节][validity?][子列帧×field_count][zone_map(恒 0)]
    /// 子列帧 = 完整列帧（含公共头 11B），递归调用 ColumnFrame::parse——真递归非跳过。
    pub(crate) fn decode_nested(data: &[u8], enc_tag: u8, flags: u8, count: u32, depth: usize) -> PaxResult<DecodedColumn> {
        if depth >= MAX_NESTED_DEPTH {
            return Err(PaxError::NestedDepthExceeded { depth, max: MAX_NESTED_DEPTH });
        }

        if enc_tag == ENC_LIST {
            // list_offsets（spec §4.3.4）：[base: u32][deltas: varint × data_count] → n+1 个 offset
            if data.len() < 4 { return Err(PaxError::UnexpectedEof { context: "list base" }); }
            let base = u32::from_le_bytes(data[0..4].try_into().unwrap());
            let mut pos = 4usize;
            let mut offsets = Vec::with_capacity(count as usize + 1);
            offsets.push(base);
            for _ in 0..count {
                let (delta, used) = crate::varint_u32_from_slice(&data[pos..])
                    .map_err(|_| PaxError::UnexpectedEof { context: "list offsets delta" })?;
                pos += used;
                let next = offsets.last().unwrap().checked_add(delta)
                    .ok_or_else(|| PaxError::VarintOverflow)?;
                offsets.push(next);
            }
            if offsets.len() != count as usize + 1 {
                return Err(PaxError::ListOffsetsLenMismatch {
                    expected: count as usize + 1,
                    actual: offsets.len(),
                });
            }

            // validity?（行级 null：整个列表缺失）
            let has_validity = flags & FLAG_HAS_VALIDITY != 0;
            let validity = if has_validity {
                let vlen = (count as usize + 7) / 8;
                if pos + vlen > data.len() { return Err(PaxError::UnexpectedEof { context: "list validity" }); }
                let v = &data[pos..pos + vlen];
                pos += vlen;
                Some(v)
            } else { None };

            // 子列帧 ×1（完整列帧，递归解析）
            // 子帧 data_count = offsets[n] = 所有列表长度之和
            let expected_child_count = *offsets.last().unwrap();
            let (child_frame, _used) = Self::parse_at(&data[pos..], expected_child_count, depth + 1)?;
            if child_frame.data_count != expected_child_count {
                return Err(PaxError::ListOffsetsLenMismatch {
                    expected: expected_child_count as usize,
                    actual: child_frame.data_count as usize,
                });
            }

            // zone_map 恒 has_stats=0（1B）——已在 frame 边界内，不消费解析器状态

            let rows: Vec<Option<ListValue>> = (0..count as usize)
                .map(|i| {
                    let is_null = validity.map_or(false, |v| v[i / 8] & (1 << (i % 8)) != 0);
                    if is_null { None } else { Some(ListValue { offsets: offsets.clone(), child: Box::new(child_frame.decoded.clone()) }) }
                })
                .collect();
            Ok(DecodedColumn::List(rows))
        } else {
            // STRUCT
            if data.len() < 2 { return Err(PaxError::UnexpectedEof { context: "struct field_count" }); }
            let field_count = u16::from_le_bytes(data[0..2].try_into().unwrap());
            if field_count == 0 { return Err(PaxError::StructFieldCountZero); }
            let mut pos = 2usize;

            // 字段名节（4.1.2 同款），字段名唯一（重复报错）
            let mut names: Vec<String> = Vec::with_capacity(field_count as usize);
            for _ in 0..field_count {
                if pos + 4 > data.len() { return Err(PaxError::UnexpectedEof { context: "struct name_len" }); }
                let name_len = u32::from_le_bytes(data[pos..pos+4].try_into().unwrap()) as usize;
                pos += 4;
                if pos + name_len > data.len() { return Err(PaxError::UnexpectedEof { context: "struct name" }); }
                let name = String::from_utf8(data[pos..pos+name_len].to_vec())
                    .map_err(|_| PaxError::InvalidUtf8 { context: "struct field name" })?;
                pos += name_len;
                if names.contains(&name) {
                    return Err(PaxError::DuplicateFieldName(name));
                }
                names.push(name);
            }

            // validity?
            let has_validity = flags & FLAG_HAS_VALIDITY != 0;
            let validity = if has_validity {
                let vlen = (count as usize + 7) / 8;
                if pos + vlen > data.len() { return Err(PaxError::UnexpectedEof { context: "struct validity" }); }
                let v = &data[pos..pos + vlen];
                pos += vlen;
                Some(v)
            } else { None };

            // 子列帧 × field_count——所有子帧 data_count 恒等本帧（STRUCT 每行同构）
            let mut fields: Vec<(String, DecodedColumn)> = Vec::with_capacity(field_count as usize);
            for _ in 0..field_count {
                let (sub, used) = Self::parse_at(&data[pos..], count, depth + 1)?;
                if sub.data_count != count {
                    return Err(PaxError::StructSubFrameDataCountMismatch {
                        expected: count,
                        actual: sub.data_count,
                    });
                }
                pos += used;
                fields.push((names[fields.len()].clone(), sub.decoded));
            }

            let rows: Vec<Option<StructValue>> = (0..count as usize)
                .map(|i| {
                    let is_null = validity.map_or(false, |v| v[i / 8] & (1 << (i % 8)) != 0);
                    if is_null { None } else { Some(StructValue { fields: fields.clone() }) }
                })
                .collect();
            Ok(DecodedColumn::Struct(rows))
        }
    }
}
