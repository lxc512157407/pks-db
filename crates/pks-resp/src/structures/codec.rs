use super::*;
pub(crate) fn read_u32(buf: &[u8], pos: &mut usize) -> Option<u32> {
    if *pos + 4 > buf.len() {
        return None;
    }
    let v = u32::from_be_bytes(buf[*pos..*pos + 4].try_into().unwrap());
    *pos += 4;
    Some(v)
}

/// 读一个 bytes 字段：u32 len + payload
pub(crate) fn read_bytes(buf: &[u8], pos: &mut usize) -> Option<Vec<u8>> {
    let len = read_u32(buf, pos)? as usize;
    if *pos + len > buf.len() {
        return None;
    }
    let v = buf[*pos..*pos + len].to_vec();
    *pos += len;
    Some(v)
}

pub(crate) fn write_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

pub(crate) fn write_bytes(out: &mut Vec<u8>, b: &[u8]) {
    write_u32(out, b.len() as u32);
    out.extend_from_slice(b);
}

// ============ Hash ============

/// Hash 编码：count + [len field len value]*
pub(crate) fn hash_encode(map: &[(Vec<u8>, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + map.len() * 16);
    write_u32(&mut out, map.len() as u32);
    for (f, v) in map {
        write_bytes(&mut out, f);
        write_bytes(&mut out, v);
    }
    out
}

/// Hash 解码（保持编码序 = 插入序）
pub(crate) fn hash_decode(buf: &[u8]) -> Option<Vec<(Vec<u8>, Vec<u8>)>> {
    let mut pos = 0;
    let count = read_u32(buf, &mut pos)? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let f = read_bytes(buf, &mut pos)?;
        let v = read_bytes(buf, &mut pos)?;
        out.push((f, v));
    }
    Some(out)
}

// ============ List ============

/// List 编码：count + [len elem]*
pub(crate) fn list_encode(items: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + items.len() * 12);
    write_u32(&mut out, items.len() as u32);
    for e in items {
        write_bytes(&mut out, e);
    }
    out
}

pub(crate) fn list_decode(buf: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut pos = 0;
    let count = read_u32(buf, &mut pos)? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(read_bytes(buf, &mut pos)?);
    }
    Some(out)
}

// ============ ZSet ============

/// ZSet 编码：count + [f64_bits(u64 BE) len member]*
pub(crate) fn zset_encode(items: &[(f64, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + items.len() * 20);
    write_u32(&mut out, items.len() as u32);
    for (score, m) in items {
        out.extend_from_slice(&score.to_bits().to_be_bytes());
        write_bytes(&mut out, m);
    }
    out
}

pub(crate) fn zset_decode(buf: &[u8]) -> Option<Vec<(f64, Vec<u8>)>> {
    let mut pos = 0;
    let count = read_u32(buf, &mut pos)? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if pos + 8 > buf.len() {
            return None;
        }
        let bits = u64::from_be_bytes(buf[pos..pos + 8].try_into().unwrap());
        pos += 8;
        let score = f64::from_bits(bits);
        let m = read_bytes(buf, &mut pos)?;
        out.push((score, m));
    }
    Some(out)
}

// ============ 引擎读写 helper ============

