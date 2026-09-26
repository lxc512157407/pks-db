use super::*;
/// 从字节切片安全取 4 字节并转 u32（边界检查 + 类型转换合一）
pub(crate) fn get_u32(data: &[u8], pos: usize) -> io::Result<u32> {
    let slice = data.get(pos..pos + 4).ok_or_else(|| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "truncated u32")
    })?;
    let arr: [u8; 4] = slice.try_into().map_err(|_| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "truncated u32")
    })?;
    Ok(u32::from_le_bytes(arr))
}

/// 从字节切片安全取 8 字节并转 i64
pub(crate) fn get_i64(data: &[u8], pos: usize) -> io::Result<i64> {
    let slice = data.get(pos..pos + 8).ok_or_else(|| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "truncated i64")
    })?;
    let arr: [u8; 8] = slice.try_into().map_err(|_| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "truncated i64")
    })?;
    Ok(i64::from_le_bytes(arr))
}

/// 从字节切片安全取 4 字节并转 u16
pub(crate) fn get_u16(data: &[u8], pos: usize) -> io::Result<u16> {
    let slice = data.get(pos..pos + 2).ok_or_else(|| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "truncated u16")
    })?;
    let arr: [u8; 2] = slice.try_into().map_err(|_| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "truncated u16")
    })?;
    Ok(u16::from_le_bytes(arr))
}

/// 从字节切片安全取 8 字节并转 u64
pub(crate) fn get_u64(data: &[u8], pos: usize) -> io::Result<u64> {
    let slice = data.get(pos..pos + 8).ok_or_else(|| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "truncated u64")
    })?;
    let arr: [u8; 8] = slice.try_into().map_err(|_| {
        io::Error::new(io::ErrorKind::UnexpectedEof, "truncated u64")
    })?;
    Ok(u64::from_le_bytes(arr))
}
