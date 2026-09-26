use super::*;
pub fn encode_column(values: &[ColumnValue]) -> Vec<u8> {
    let encoding = choose_encoding(values);
    let mut buf = Vec::with_capacity(values.len() * 8);
    buf.push(encoding as u8);

    match encoding {
        ColumnEncoding::Raw => {
            // 原样存：后续由 zstd 压缩
            let serialized = crate::pax_compress::serialize_column_values(values);
            buf.extend_from_slice(&serialized);
        }
        ColumnEncoding::Rle => encode_rle(values, &mut buf),
        ColumnEncoding::Delta => encode_delta(values, &mut buf),
        ColumnEncoding::BitPack => encode_bitpack(values, &mut buf),
        ColumnEncoding::Dictionary => encode_dictionary(values, &mut buf),
        ColumnEncoding::Fsst => {
            // 大小对账：FSST 载荷含序列化符号表，数据无高频子串时会倒挂
            // 原样序列化——此时改写标签为 Raw（写前比较，防亏本）。
            let raw = crate::pax_compress::serialize_column_values(values);
            let payload = encode_fsst_payload(values);
            if payload.len() >= raw.len() {
                if let Some(first) = buf.first_mut() {
                    *first = ColumnEncoding::Raw as u8;
                }
                buf.extend_from_slice(&raw);
            } else {
                buf.extend_from_slice(&payload);
            }
        }
    }

    buf
}

/// 解码一列
pub fn decode_column(data: &[u8]) -> io::Result<Vec<ColumnValue>> {
    let Some(&tag) = data.first() else {
        return Ok(Vec::new());
    };
    let encoding = ColumnEncoding::from_u8(tag).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("Unknown column encoding: 0x{tag:02X}"),
        )
    })?;
    let payload = data.get(1..).unwrap_or_default();

    match encoding {
        ColumnEncoding::Raw => crate::pax_compress::deserialize_column(payload),
        ColumnEncoding::Rle => decode_rle(payload),
        ColumnEncoding::Delta => decode_delta(payload),
        ColumnEncoding::BitPack => decode_bitpack(payload),
        ColumnEncoding::Dictionary => decode_dictionary(payload),
        ColumnEncoding::Fsst => decode_fsst(payload),
    }
}
