use super::*;
pub(crate) fn cmd_incr(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], delta: i64) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments");
    }
    // ensure_ns 提前：ns 不存在时 engine.get 返回 NamespaceNotFound 而非 Ok(None)
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    match h.engine.get(h.db_ns(), &rest[0]) {
        Ok(Some(v)) => {
            let cur: i64 = match String::from_utf8_lossy(&v).parse() {
                Ok(n) => n,
                Err(_) => return Reply::err("value is not an integer or out of range"),
            };
            let new = cur.wrapping_add(delta);
            match h.engine.insert(h.db_ns(), &rest[0], new.to_string().as_bytes()) {
                Ok(_) => Reply::Integer(new),
                Err(e) => Reply::err(format!("incr failed: {e:?}")),
            }
        }
        Ok(None) => {
            let new = delta;
            match h.engine.insert(h.db_ns(), &rest[0], new.to_string().as_bytes()) {
                Ok(_) => Reply::Integer(new),
                Err(e) => Reply::err(format!("incr failed: {e:?}")),
            }
        }
        Err(_) => Reply::err("get failed"),
    }
}

pub(crate) fn cmd_incrby(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'incrby'");
    }
    let Ok(delta) = String::from_utf8_lossy(&rest[1]).parse::<i64>() else {
        return Reply::err("value is not an integer or out of range");
    };
    cmd_incr(h, &rest[..1], delta)
}

pub(crate) fn cmd_decrby(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'decrby'");
    }
    let Ok(delta) = String::from_utf8_lossy(&rest[1]).parse::<i64>() else {
        return Reply::err("value is not an integer or out of range");
    };
    cmd_incr(h, &rest[..1], delta.wrapping_neg())
}

pub(crate) fn cmd_append(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'append'");
    }
    let (key, val) = (&rest[0], &rest[1]);
    let old = h.engine.get(h.db_ns(), key).ok().flatten().unwrap_or_default();
    let mut combined = old;
    combined.extend_from_slice(val);
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    match h.engine.insert(h.db_ns(), key, &combined) {
        Ok(_) => Reply::Integer(combined.len() as i64),
        Err(e) => Reply::err(format!("append failed: {e:?}")),
    }
}

pub(crate) fn cmd_strlen(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'strlen'");
    }
    match h.engine.get(h.db_ns(), &rest[0]) {
        Ok(Some(v)) => Reply::Integer(v.len() as i64),
        _ => Reply::Integer(0),
    }
}

pub(crate) fn cmd_mset(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() || rest.len() % 2 != 0 {
        return Reply::err("wrong number of arguments for 'mset'");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let pairs: Vec<(Vec<u8>, Vec<u8>)> =
        rest.chunks(2).map(|c| (c[0].clone(), c[1].clone())).collect();
    match h.engine.insert_many(h.db_ns(), &pairs) {
        Ok(_) => Reply::ok(),
        Err(_) => {
            for (k, v) in &pairs {
                if h.engine.insert(h.db_ns(), k, v).is_err() {
                    return Reply::err("mset failed");
                }
            }
            Reply::ok()
        }
    }
}

pub(crate) fn cmd_mget(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'mget'");
    }
    // TTL 惰性检查（29-🟠-12：修复前 MGET 无过期检查——过期键经 MGET 复活
    // 可见；GET 同款 expire_if_due_indexed，索引 miss 免锁零成本）。
    for key in rest {
        expire_if_due_indexed(h, key);
    }
    let keys: Vec<&[u8]> = rest.iter().map(|k| k.as_slice()).collect();
    match h.engine.get_many_option(h.db_ns(), &keys) {
        // 保位返回（含 miss 的 None）——重复 key 与 Redis 同语义（各自返回），
        // 且免 pairs→HashMap 中转的逐 key 哈希 + 键克隆。
        Ok(vals) => Reply::Array(
            vals.into_iter()
                .map(|v| match v {
                    Some(b) => Reply::Bulk(Some(b)),
                    None => Reply::Bulk(None),
                })
                .collect(),
        ),
        Err(_) => Reply::Array(rest.iter().map(|_| Reply::Bulk(None)).collect()),
    }
}

pub(crate) fn cmd_getset(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'getset'");
    }
    let old = h.engine.get(h.db_ns(), &rest[0]).ok().flatten();
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    match h.engine.insert(h.db_ns(), &rest[0], &rest[1]) {
        Ok(_) => Reply::Bulk(old),
        Err(e) => Reply::err(format!("getset failed: {e:?}")),
    }
}

/// SETNX key value：键不存在时设值（返 1），已存在返 0 不覆盖。
/// 检查存在性包含 string 主键 + 4 类结构键（RENAME 后结构键也被视作"已存在"）。
pub(crate) fn cmd_setnx(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'setnx'");
    }
    let (k, v) = (&rest[0], &rest[1]);
    if check_not_reserved(k).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    if io(h).key_any_exists(k) {
        return Reply::Integer(0);
    }
    match h.engine.insert(h.db_ns(), k, v) {
        Ok(_) => Reply::Integer(1),
        Err(e) => Reply::err(format!("setnx failed: {e:?}")),
    }
}

/// GETRANGE key start stop：start/stop 可负（-1=末位）。越界裁剪。
/// Redis 6.0+ deprecated 为 SUBSTR；GETRANGE 仍接受。
pub(crate) fn cmd_getrange(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'getrange'");
    }
    expire_if_due_indexed(h, &rest[0]);
    let Some(v) = h.engine.get(h.db_ns(), &rest[0]).ok().flatten() else {
        return Reply::Bulk(None);
    };
    let Ok(start) = parse_signed(&rest[1]) else {
        return Reply::err("value is not an integer or out of range");
    };
    let Ok(stop) = parse_signed(&rest[2]) else {
        return Reply::err("value is not an integer or out of range");
    };
    let n = v.len() as isize;
    let s = if start < 0 { (n + start).max(0) } else { start.min(n) } as usize;
    let e_inclusive = if stop < 0 { n + stop } else { stop };
    let e = e_inclusive.min(n - 1);
    if (s as isize) > e {
        return Reply::Bulk(Some(b"".to_vec()));
    }
    Reply::Bulk(Some(v[s..=e as usize].to_vec()))
}

/// SETRANGE key offset value：从 offset 起覆盖 value；空位填 0。
/// 键不存在时按 offset+value.len() 创建空串后再覆盖；offset<0 报错。
pub(crate) fn cmd_setrange(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'setrange'");
    }
    if check_not_reserved(&rest[0]).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let Ok(offset) = parse_signed(&rest[1]) else {
        return Reply::err("value is not an integer or out of range");
    };
    if offset < 0 {
        return Reply::err("offset is out of range");
    }
    let off = offset as usize;
    let value = &rest[2];
    let mut buf = h.engine.get(h.db_ns(), &rest[0]).ok().flatten().unwrap_or_default();
    let needed = off + value.len();
    if buf.len() < needed {
        buf.resize(needed, 0);
    }
    buf[off..off + value.len()].copy_from_slice(value);
    match h.engine.insert(h.db_ns(), &rest[0], &buf) {
        Ok(_) => Reply::Integer(buf.len() as i64),
        Err(e) => Reply::err(format!("setrange failed: {e:?}")),
    }
}

/// RENAME key newkey：src 不存在返 ERR；dst 旧值覆盖；结构键迁移。
pub(crate) fn cmd_rename(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'rename'");
    }
    let (src, dst) = (&rest[0], &rest[1]);
    if check_not_reserved(dst).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    let ioh = io(h);
    if !ioh.key_any_exists(src) {
        return Reply::err("no such key");
    }
    ioh.delete_user_key(dst);
    ioh.rename_user_key(src, dst);
    Reply::ok()
}

/// RENAMENX key newkey：newkey 已存在返 0；迁移返 1。
pub(crate) fn cmd_renamenx(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'renamenx'");
    }
    let (src, dst) = (&rest[0], &rest[1]);
    if check_not_reserved(dst).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    let ioh = io(h);
    if !ioh.key_any_exists(src) {
        return Reply::err("no such key");
    }
    if ioh.key_any_exists(dst) {
        return Reply::Integer(0);
    }
    ioh.rename_user_key(src, dst);
    Reply::Integer(1)
}

/// 解析有符号整数（GETRANGE/SETRANGE 共用辅助）
pub(crate) fn parse_signed(b: &[u8]) -> Result<isize, std::num::ParseIntError> {
    std::str::from_utf8(b)
        .map_err(|_| "0".parse::<isize>().unwrap_err())?
        .parse::<isize>()
}

/// INCRBYFLOAT key increment：浮点自增。格式化走 Rust {}（整值无小数点、
/// 最短表示）——与 Redis 输出在常见值上一致，极端精度场景登记差异。
pub(crate) fn cmd_incrbyfloat(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'incrbyfloat'");
    }
    let key = &rest[0];
    let Ok(delta) = String::from_utf8_lossy(&rest[1]).parse::<f64>() else {
        return Reply::err("value is not a valid float");
    };
    expire_if_due_indexed(h, key);
    let cur = match h.engine.get(h.db_ns(), key) {
        Ok(Some(v)) => match String::from_utf8_lossy(&v).parse::<f64>() {
            Ok(f) => f,
            Err(_) => return Reply::err("value is not a valid float"),
        },
        _ => 0.0,
    };
    let new = cur + delta;
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    // BATCH-146 渲染口径：r8 INCRBYFLOAT 用 long double（80-bit）计算，
    // 纯 f64 会出 `1.6400000000000001` 尾差（差分实测 1.5+0.14）。定标
    // 近似：操作数按 1e12 定标做 i128 十进制加法——常规值（语料面）与 r8
    // 逐位对齐；超 12 位小数/科学计数/超大整数回退 f64 直算直渲染（诚实
    // 边界，r8 long double 全域覆盖不可达——Rust 无 80-bit 浮点）。
    let render = match (dec_scaled(cur), dec_scaled(delta)) {
        (Some(a), Some(b)) => render_scaled(a + b),
        _ => format!("{new}"),
    };
    match h.engine.insert(h.db_ns(), key, render.as_bytes()) {
        Ok(_) => Reply::Bulk(Some(render.into_bytes())),
        Err(e) => Reply::err(format!("incrbyfloat failed: {e:?}")),
    }
}

/// 十进制定标：f64 值的定点文本 → 1e12 定标 i128（超 12 位小数 None）。
fn dec_scaled(v: f64) -> Option<i128> {
    let s = format!("{v}");
    let (int_part, frac) = match s.split_once('.') {
        Some((i, f)) => (i.to_string(), f.to_string()),
        None => (s, String::new()),
    };
    // 科学计数形态（e/E）走回退
    if int_part.contains('e') || int_part.contains('E') {
        return None;
    }
    if frac.len() > 12 {
        return None;
    }
    let neg = int_part.starts_with('-');
    let ip: i128 = int_part.trim_start_matches('-').parse().ok()?;
    let fp: i128 = if frac.is_empty() {
        0
    } else {
        format!("{}{}", frac, "0".repeat(12 - frac.len())).parse().ok()?
    };
    let mag = ip.checked_mul(1_000_000_000_000)?.checked_add(fp)?;
    Some(if neg { -mag } else { mag })
}

/// 定标值 → 最短十进制定点渲染（剥尾随零；整数形态无小数点）。
fn render_scaled(scaled: i128) -> String {
    let neg = scaled < 0;
    let a = scaled.abs();
    let ip = a / 1_000_000_000_000;
    let fp = a % 1_000_000_000_000;
    if fp == 0 {
        return format!("{}{}", if neg { "-" } else { "" }, ip);
    }
    let mut f = format!("{:012}", fp);
    while f.ends_with('0') {
        f.pop();
    }
    format!("{}{}.{}", if neg { "-" } else { "" }, ip, f)
}

/// MSETNX key value [key value ...]：全部 key 均不存在时才设置（原子语义：
/// 任一存在 → 整体不动）。返回 1/0。
pub(crate) fn cmd_msetnx(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() || rest.len() % 2 != 0 {
        return Reply::err("wrong number of arguments for 'msetnx'");
    }
    if rest.chunks(2).any(|p| key_exists(h, &p[0])) {
        return Reply::Integer(0);
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    for pair in rest.chunks(2) {
        if let Err(e) = h.engine.insert(h.db_ns(), &pair[0], &pair[1]) {
            return Reply::err(format!("msetnx failed: {e:?}"));
        }
    }
    Reply::Integer(1)
}
