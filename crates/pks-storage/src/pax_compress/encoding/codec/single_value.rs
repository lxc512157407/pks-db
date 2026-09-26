use super::*;
pub(crate) fn encode_single_value(v: &ColumnValue, buf: &mut Vec<u8>) {
    match v {
        ColumnValue::Null => buf.push(0x00),
        ColumnValue::I64(n) => {
            buf.push(0x01);
            buf.extend_from_slice(&n.to_le_bytes());
        }
        ColumnValue::F64(f) => {
            buf.push(0x02);
            buf.extend_from_slice(&f.to_le_bytes());
        }
        ColumnValue::Str(s) => {
            buf.push(0x03);
            let sb = s.as_bytes();
            buf.extend_from_slice(&(sb.len() as u32).to_le_bytes());
            buf.extend_from_slice(sb);
        }
        ColumnValue::Bool(b) => {
            buf.push(0x04);
            buf.push(if *b { 1 } else { 0 });
        }
        _ => {
            buf.push(0x00); // 其他类型退化为 Null
        }
    }
}

pub(crate) fn decode_single_value(data: &[u8], pos: usize) -> io::Result<(ColumnValue, usize)> {
    let Some(&tag) = data.get(pos) else {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "value tag"));
    };
    let mut consumed = 1;
    let value = match tag {
        0x00 => ColumnValue::Null,
        0x01 => {
            let v = get_i64(data, pos + 1).map_err(|_| {
                io::Error::new(io::ErrorKind::UnexpectedEof, "I64")
            })?;
            consumed += 8;
            ColumnValue::I64(v)
        }
        0x02 => {
            let slice = data.get(pos + 1..pos + 9).ok_or_else(|| {
                io::Error::new(io::ErrorKind::UnexpectedEof, "F64")
            })?;
            let arr: [u8; 8] = slice.try_into().map_err(|_| {
                io::Error::new(io::ErrorKind::UnexpectedEof, "F64")
            })?;
            consumed += 8;
            ColumnValue::F64(f64::from_le_bytes(arr))
        }
        0x03 => {
            let len = get_u32(data, pos + 1).map_err(|_| {
                io::Error::new(io::ErrorKind::UnexpectedEof, "Str len")
            })? as usize;
            consumed += 4 + len;
            let slice = data.get(pos + 5..pos + 5 + len).ok_or_else(|| {
                io::Error::new(io::ErrorKind::UnexpectedEof, "Str data")
            })?;
            let s = String::from_utf8_lossy(slice).into_owned();
            ColumnValue::Str(s)
        }
        0x04 => {
            let Some(&b) = data.get(pos + 1) else {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Bool"));
            };
            consumed += 1;
            ColumnValue::Bool(b != 0)
        }
        _ => ColumnValue::Null,
    };
    Ok((value, consumed))
}
