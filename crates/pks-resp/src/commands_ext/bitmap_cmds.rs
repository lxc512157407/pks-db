//! BATCH-129：BITMAP 命令族——`SETBIT` / `GETBIT` / `BITCOUNT` /
//! `BITPOS` / `BITOP`。
//!
//! # 存储形态
//!
//! 与 Redis 同构：bitmap 就是普通 string 的位视图——值即大端字节序二进制串，
//! 第 0 位 = 首字节最高位（MSB-first，Redis 口径）。因此 bitmap key 与
//! GET/SET/STRLEN 天然同域（`STRLEN` 可见字节长、`SET` 覆盖即重置位图）。
//!
//! # 能力边界（对齐 Redis，可核验）
//!
//! - `SETBIT` offset 上限 2^32-1（Redis 同）；返回旧位。
//! - `BITCOUNT` 支持 `[start end [BYTE|BIT]]`（Redis 7 的 BIT 单位）；缺省全量。
//! - `BITPOS` 支持 `bit [start [end [BYTE|BIT]]]`；空串且求 0 → 0（Redis：
//!   空 key 的 BITPOS 0 返回 0）、求 1 → -1。
//! - `BITOP AND|OR|XOR|NOT dest key [key...]`：NOT 只允许单源；结果字节长 =
//!   最长输入（AND 按短输入补 0 视为 0 → 结果仍为最长长度，Redis 同）；
//!   空结果删 dest（Redis：结果为空串则删除目标键），返回结果字节长。
//! - 全部命令走 maxmemory 闸门（写入类已在 `is_memory_growth_cmd` 登记）。

use super::*;

/// Redis `SETBIT` 的 offset 上限（2^32-1 位 = 512MB 字符串）。
const MAX_BIT_OFFSET: u64 = (1u64 << 32) - 1;

/// 取字节数组的第 `bit` 位（MSB-first，越界视为 0）。
#[inline]
fn get_bit(buf: &[u8], bit: u64) -> u8 {
    let byte = (bit / 8) as usize;
    let off = 7 - (bit % 8) as u32;
    buf.get(byte).map(|b| (b >> off) & 1).unwrap_or(0)
}

/// 置位（按需扩展缓冲；MSB-first）。
#[inline]
fn set_bit(buf: &mut Vec<u8>, bit: u64, value: u8) {
    let byte = (bit / 8) as usize;
    if buf.len() <= byte {
        buf.resize(byte + 1, 0);
    }
    let off = 7 - (bit % 8) as u32;
    if value != 0 {
        buf[byte] |= 1u8 << off;
    } else {
        buf[byte] &= !(1u8 << off);
    }
}

/// 解析非负整数参数（Redis 错误原文）。
fn parse_u64_arg(arg: &[u8]) -> Result<u64, Reply> {
    match String::from_utf8_lossy(arg).parse::<u64>() {
        Ok(n) => Ok(n),
        Err(_) => Err(Reply::err("value is not an integer or out of range")),
    }
}

fn parse_i64_arg(arg: &[u8]) -> Result<i64, Reply> {
    match String::from_utf8_lossy(arg).parse::<i64>() {
        Ok(n) => Ok(n),
        Err(_) => Err(Reply::err("value is not an integer or out of range")),
    }
}

/// 把 `[start, end]`（含负索引，BYTE 或 BIT 单位）换算成闭区间位范围。
/// `total_bits` = 字符串总位数（`len*8`）；空串由调用方先行处理。
fn range_bits(start: i64, end: i64, total_bits: u64, bit_unit: bool) -> Option<(u64, u64)> {
    // 单位域上界：BIT 模式 = 位数；BYTE 模式 = 字节数
    let total_units = if bit_unit {
        total_bits as i64
    } else {
        (total_bits / 8) as i64
    };
    let max_idx = total_units - 1;
    let norm = |v: i64| -> i64 {
        if v < 0 {
            (total_units + v).max(0).min(total_units)
        } else {
            v.min(total_units)
        }
    };
    let (s, e) = (norm(start), norm(end));
    if s > e || s > max_idx || e < 0 {
        return None;
    }
    if bit_unit {
        Some((s as u64, e as u64))
    } else {
        // BYTE 单位：闭区间字节 → 位区间
        Some((s as u64 * 8, (e as u64 * 8 + 7).min(total_bits.saturating_sub(1))))
    }
}

/// `SETBIT key offset value`
pub(crate) fn cmd_setbit(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'setbit'");
    }
    let offset = match parse_u64_arg(&rest[1]) {
        Ok(v) if v <= MAX_BIT_OFFSET => v,
        Ok(_) => return Reply::err("bit offset is not an integer or out of range"),
        Err(e) => return e,
    };
    let value = match parse_u64_arg(&rest[2]) {
        Ok(0) => 0u8,
        Ok(1) => 1u8,
        Ok(_) => {
            return Reply::err("The bit argument must be 1 or 0.");
        }
        Err(e) => return e,
    };
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let mut buf = match h.engine.get(h.db_ns(), &rest[0]) {
        Ok(v) => v.unwrap_or_default(),
        Err(e) => return Reply::err(format!("get failed: {e:?}")),
    };
    let old = get_bit(&buf, offset);
    if old != value {
        set_bit(&mut buf, offset, value);
        if let Err(e) = h.engine.insert(h.db_ns(), &rest[0], &buf) {
            return Reply::err(format!("setbit failed: {e:?}"));
        }
    }
    Reply::Integer(old as i64)
}

/// `GETBIT key offset`
pub(crate) fn cmd_getbit(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'getbit'");
    }
    let offset = match parse_u64_arg(&rest[1]) {
        Ok(v) if v <= MAX_BIT_OFFSET => v,
        Ok(_) => return Reply::err("bit offset is not an integer or out of range"),
        Err(e) => return e,
    };
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    match h.engine.get(h.db_ns(), &rest[0]) {
        Ok(Some(v)) => Reply::Integer(get_bit(&v, offset) as i64),
        Ok(None) => Reply::Integer(0),
        Err(_) => Reply::Integer(0),
    }
}

/// `BITCOUNT key [start end [BYTE|BIT]]`
pub(crate) fn cmd_bitcount(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() || rest.len() > 4 {
        return Reply::err("syntax error");
    }
    // Redis：start/end 必须成对（只给 start = 语法错误）
    if rest.len() == 2 {
        return Reply::err("syntax error");
    }
    let bit_unit = match rest.get(3) {
        None => false,
        Some(u) => {
            let u = u.to_ascii_lowercase();
            if u == b"bit" {
                true
            } else if u == b"byte" {
                false
            } else {
                return Reply::err("syntax error");
            }
        }
    };
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let buf = match h.engine.get(h.db_ns(), &rest[0]) {
        Ok(v) => v.unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let total_bits = buf.len() as u64 * 8;
    let (lo, hi) = if rest.len() == 1 {
        (0, total_bits.saturating_sub(1))
    } else {
        let start = match parse_i64_arg(&rest[1]) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let end = match parse_i64_arg(&rest[2]) {
            Ok(v) => v,
            Err(e) => return e,
        };
        if total_bits == 0 {
            return Reply::Integer(0);
        }
        match range_bits(start, end, total_bits, bit_unit) {
            Some(r) => r,
            None => return Reply::Integer(0),
        }
    };
    if total_bits == 0 {
        return Reply::Integer(0);
    }
    let mut count = 0i64;
    for bit in lo..=hi {
        count += get_bit(&buf, bit) as i64;
    }
    Reply::Integer(count)
}

/// `BITPOS key bit [start [end [BYTE|BIT]]]`
pub(crate) fn cmd_bitpos(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 || rest.len() > 5 {
        return Reply::err("syntax error");
    }
    let want = match parse_u64_arg(&rest[1]) {
        Ok(0) => 0u8,
        Ok(1) => 1u8,
        Ok(_) => {
            return Reply::err("The bit argument must be 1 or 0.");
        }
        Err(e) => return e,
    };
    let bit_unit = match rest.get(4) {
        None => false,
        Some(u) => {
            let u = u.to_ascii_lowercase();
            if u == b"bit" {
                true
            } else if u == b"byte" {
                false
            } else {
                return Reply::err("syntax error");
            }
        }
    };
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let buf = match h.engine.get(h.db_ns(), &rest[0]) {
        Ok(v) => v.unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    let total_bits = buf.len() as u64 * 8;
    if total_bits == 0 {
        // Redis 契约：空 key 求 0 → 0；求 1 → -1
        return Reply::Integer(if want == 0 { 0 } else { -1 });
    }
    let (lo, hi) = if rest.len() == 2 {
        (0, total_bits - 1)
    } else {
        let start = match parse_i64_arg(&rest[2]) {
            Ok(v) => v,
            Err(e) => return e,
        };
        let end = if rest.len() >= 4 {
            match parse_i64_arg(&rest[3]) {
                Ok(v) => v,
                Err(e) => return e,
            }
        } else if want == 0 {
            // 无 end 且查 0：清位可能不存在的尾区间 → 允许到总长（含尾部隐含 0）
            total_bits as i64 / if bit_unit { 1 } else { 8 }
        } else {
            total_bits as i64 / if bit_unit { 1 } else { 8 }
        };
        match range_bits(start, end, total_bits, bit_unit) {
            Some(r) => r,
            None => return Reply::Integer(-1),
        }
    };
    for bit in lo..=hi {
        if get_bit(&buf, bit) == want {
            return Reply::Integer(bit as i64);
        }
    }
    // 查 0 且未限 end：尾部隐含 0（Redis：返回字符串长度对应的位位置）
    if want == 0 && rest.len() < 4 {
        return Reply::Integer(total_bits as i64);
    }
    Reply::Integer(-1)
}

/// `BITOP AND|OR|XOR|NOT dest key [key...]`
pub(crate) fn cmd_bitop(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 3 {
        return Reply::err("wrong number of arguments for 'bitop'");
    }
    let op = rest[0].to_ascii_uppercase();
    let dest = &rest[1];
    let sources = &rest[2..];
    if op == b"NOT" && sources.len() != 1 {
        return Reply::err("BITOP NOT must be called with a single source key.");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let mut inputs: Vec<Vec<u8>> = Vec::with_capacity(sources.len());
    for src in sources {
        match h.engine.get(h.db_ns(), src) {
            Ok(v) => inputs.push(v.unwrap_or_default()),
            Err(_) => inputs.push(Vec::new()),
        }
    }
    let max_len = inputs.iter().map(|v| v.len()).max().unwrap_or(0);
    if max_len == 0 {
        // 结果空串 ⇒ 删除目标（Redis 语义）
        let _ = h.engine.remove(h.db_ns(), dest);
        return Reply::Integer(0);
    }
    let mut out = vec![0u8; max_len];
    match op.as_slice() {
        b"AND" => {
            // 短输入按 0 补齐（AND 0 = 0）——等价：只对全部输入都有字节的位置做与
            let min_len = inputs.iter().map(|v| v.len()).min().unwrap_or(0);
            for i in 0..max_len {
                out[i] = if i < min_len {
                    inputs.iter().fold(0xffu8, |acc, v| acc & v[i])
                } else {
                    0
                };
            }
        }
        b"OR" => {
            for i in 0..max_len {
                out[i] = inputs
                    .iter()
                    .fold(0u8, |acc, v| acc | v.get(i).copied().unwrap_or(0));
            }
        }
        b"XOR" => {
            for i in 0..max_len {
                out[i] = inputs
                    .iter()
                    .fold(0u8, |acc, v| acc ^ v.get(i).copied().unwrap_or(0));
            }
        }
        b"NOT" => {
            out = inputs[0].iter().map(|b| !b).collect();
        }
        _ => return Reply::err("syntax error"),
    }
    if let Err(e) = h.engine.insert(h.db_ns(), dest, &out) {
        return Reply::err(format!("bitop failed: {e:?}"));
    }
    Reply::Integer(out.len() as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bit_get_set_msb_first() {
        let mut buf = Vec::new();
        // 第 0 位 = 首字节 MSB
        set_bit(&mut buf, 0, 1);
        set_bit(&mut buf, 7, 1);
        assert_eq!(buf, vec![0b1000_0001]);
        assert_eq!(get_bit(&buf, 0), 1);
        assert_eq!(get_bit(&buf, 1), 0);
        assert_eq!(get_bit(&buf, 7), 1);
        // 越界 = 0；按需扩展
        assert_eq!(get_bit(&buf, 100), 0);
        set_bit(&mut buf, 16, 1);
        assert_eq!(buf.len(), 3);
        assert_eq!(buf[2], 0b1000_0000);
        // 清位
        set_bit(&mut buf, 0, 0);
        assert_eq!(get_bit(&buf, 0), 0);
    }

    #[test]
    fn range_bits_byte_and_bit_units() {
        // 3 字节 = 24 位
        assert_eq!(range_bits(0, 0, 24, false), Some((0, 7)));
        assert_eq!(range_bits(1, 1, 24, false), Some((8, 15)));
        assert_eq!(range_bits(-1, -1, 24, false), Some((16, 23)));
        assert_eq!(range_bits(0, 5, 24, true), Some((0, 5)));
        assert_eq!(range_bits(-2, -1, 24, true), Some((22, 23)));
        // start > end ⇒ None
        assert_eq!(range_bits(2, 1, 24, false), None);
    }
}
