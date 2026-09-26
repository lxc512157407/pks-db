use super::*;
pub(crate) fn cmd_lpush(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'lpush'");
    }
    let key = &rest[0];
    if check_not_reserved(key).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let mut items: Vec<Vec<u8>> = rest[1..].iter().map(|v| v.clone()).collect();
    items.reverse(); // 顺序：lpush a b c = [c, b, a]
    let old = io(h).list_load(key);
    items.extend(old);
    match io(h).list_store(key, &items) {
        Ok(()) => Reply::Integer(items.len() as i64),
        Err(e) => Reply::err(format!("lpush failed: {e}")),
    }
}

pub(crate) fn cmd_rpush(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'rpush'");
    }
    let key = &rest[0];
    if check_not_reserved(key).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let mut items = io(h).list_load(key);
    items.extend(rest[1..].iter().map(|v| v.clone()));
    match io(h).list_store(key, &items) {
        Ok(()) => Reply::Integer(items.len() as i64),
        Err(e) => Reply::err(format!("rpush failed: {e}")),
    }
}

/// LPOP/RPOP key [count]：count 形态（Redis 6.2）返回数组（key 缺失 → nil）
pub(crate) fn cmd_lpop(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], left: bool) -> Reply {
    if rest.is_empty() || rest.len() > 2 {
        return Reply::err("wrong number of arguments for 'lpop/rpop'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let mut items = io(h).list_load(key);
    if items.is_empty() {
        return Reply::Bulk(None);
    }
    match rest.get(1) {
        None => {
            let popped = if left {
                items.remove(0)
            } else {
                items.pop().unwrap()
            };
            let _ = io(h).list_store(key, &items);
            Reply::Bulk(Some(popped))
        }
        Some(c) => {
            let Ok(n) = String::from_utf8_lossy(c).parse::<usize>() else {
                return Reply::err("value is not an integer or out of range");
            };
            let take = n.min(items.len());
            let popped: Vec<Vec<u8>> = if left {
                items.drain(..take).collect()
            } else {
                items.drain(items.len() - take..).collect()
            };
            let _ = io(h).list_store(key, &items);
            Reply::Array(popped.into_iter().map(|v| Reply::Bulk(Some(v))).collect())
        }
    }
}

pub(crate) fn cmd_lrange(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'lrange'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let items = io(h).list_load(key);
    let Ok(start) = String::from_utf8_lossy(&rest[1]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let Ok(stop) = String::from_utf8_lossy(&rest[2]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let len = items.len() as isize;
    let start = if start < 0 { len + start } else { start };
    let stop = if stop < 0 { len + stop } else { stop };
    if start > stop || start >= len {
        return Reply::Array(vec![]);
    }
    let start = start.max(0) as usize;
    let stop = (stop + 1).min(len) as usize;
    Reply::Array(items[start..stop].iter().map(|v| Reply::Bulk(Some(v.clone()))).collect())
}

pub(crate) fn cmd_llen(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'llen'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    Reply::Integer(io(h).list_load(key).len() as i64)
}

pub(crate) fn cmd_lindex(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'lindex'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let items = io(h).list_load(key);
    let Ok(idx) = String::from_utf8_lossy(&rest[1]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let len = items.len() as isize;
    let idx = if idx < 0 { len + idx } else { idx };
    if idx < 0 || idx >= len {
        return Reply::Bulk(None);
    }
    Reply::Bulk(Some(items[idx as usize].clone()))
}

pub(crate) fn cmd_ltrim(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'ltrim'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let mut items = io(h).list_load(key);
    let Ok(start) = String::from_utf8_lossy(&rest[1]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let Ok(stop) = String::from_utf8_lossy(&rest[2]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let len = items.len() as isize;
    let start = if start < 0 { len + start } else { start };
    let stop = if stop < 0 { len + stop } else { stop };
    if start > stop || start >= len {
        items.clear();
    } else {
        let start = start.max(0) as usize;
        let stop = (stop + 1).min(len) as usize;
        items = items[start..stop].to_vec();
    }
    let _ = io(h).list_store(key, &items);
    Reply::ok()
}

/// LSET key index value：index 处元素设为 value（负 index 支持）。
/// index 越界返 ERR "index out of range"。
pub(crate) fn cmd_lset(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'lset'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let mut items = io(h).list_load(key);
    let Ok(idx) = String::from_utf8_lossy(&rest[1]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let len = items.len() as isize;
    let idx = if idx < 0 { len + idx } else { idx };
    if idx < 0 || idx >= len {
        return Reply::err("index out of range");
    }
    items[idx as usize] = rest[2].clone();
    match io(h).list_store(key, &items) {
        Ok(()) => Reply::ok(),
        Err(e) => Reply::err(format!("lset failed: {e}")),
    }
}

/// LINSERT key BEFORE|AFTER pivot value：在 pivot 之前/后插入 value。
/// pivot 不存在返 0；成功返新 list 长度。
pub(crate) fn cmd_linsert(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 4 {
        return Reply::err("wrong number of arguments for 'linsert'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let pos = match String::from_utf8_lossy(&rest[1]).to_lowercase().as_str() {
        "before" => -1isize, // 负标记 before
        "after" => 1isize,
        _ => return Reply::err("syntax error"),
    };
    let pivot = &rest[2];
    let value: Vec<u8> = rest[3].clone();
    let items = io(h).list_load(key);
    let idx = items.iter().position(|e| e == pivot);
    let Some(i) = idx else {
        return Reply::Integer(0);
    };
    let mut items = items;
    let insert_at = if pos < 0 { i } else { i + 1 };
    items.insert(insert_at, value);
    match io(h).list_store(key, &items) {
        Ok(()) => Reply::Integer(items.len() as i64),
        Err(e) => Reply::err(format!("linsert failed: {e}")),
    }
}

/// LREM key count value：count > 0 从头删 count 个；< 0 从尾删 |count| 个；= 0 全删。
/// 返实际删除数。
pub(crate) fn cmd_lrem(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'lrem'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let Ok(count) = String::from_utf8_lossy(&rest[1]).parse::<i64>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let target = &rest[2];
    let mut items = io(h).list_load(key);
    let before = items.len();
    if count == 0 {
        items.retain(|e| e != target);
    } else if count > 0 {
        let mut left = count as usize;
        items.retain(|e| {
            if left > 0 && e == target {
                left -= 1;
                false
            } else {
                true
            }
        });
    } else {
        let mut left = (-count) as usize;
        items.reverse();
        items.retain(|e| {
            if left > 0 && e == target {
                left -= 1;
                false
            } else {
                true
            }
        });
        items.reverse();
    }
    let removed = (before - items.len()) as i64;
    let _ = io(h).list_store(key, &items);
    Reply::Integer(removed)
}

/// RPOPLPUSH src dst（Redis 6.2 deprecated，替代 LMOVE；保留兼容）：
/// src 尾弹一个 push 到 dst 头。dst 不存在时自动创建。src 空返 nil。
pub(crate) fn cmd_rpoplpush(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'rpoplpush'");
    }
    let (src, dst) = (&rest[0], &rest[1]);
    expire_if_due_indexed(h, src);
    expire_if_due_indexed(h, dst);
    if check_not_reserved(dst).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let mut items = io(h).list_load(src);
    let Some(v) = items.pop() else {
        return Reply::Bulk(None);
    };
    let _ = io(h).list_store(src, &items);
    let mut dst_items = io(h).list_load(dst);
    dst_items.insert(0, v.clone());
    match io(h).list_store(dst, &dst_items) {
        Ok(()) => Reply::Bulk(Some(v)),
        Err(e) => Reply::err(format!("rpoplpush failed: {e}")),
    }
}

/// LPUSHX/RPUSHX key value [value ...]：仅当 key 存在且为非空 list 时推入
pub(crate) fn cmd_lpushx(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], left: bool) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'lpushx/rpushx'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let mut items = io(h).list_load(key);
    if items.is_empty() && !key_exists(h, key) {
        return Reply::Integer(0);
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    if left {
        // LPUSHX 语义：依次前插（c、d 依次插 → d 在最前）
        for v in rest[1..].iter() {
            items.insert(0, v.clone());
        }
    } else {
        items.extend(rest[1..].iter().cloned());
    }
    match io(h).list_store(key, &items) {
        Ok(()) => Reply::Integer(items.len() as i64),
        Err(e) => Reply::err(format!("lpushx failed: {e}")),
    }
}

/// LMOVE src dst LEFT|RIGHT LEFT|RIGHT（Redis 6.2）：RPOPLPUSH 的泛化。
/// src 缺失 → nil。
pub(crate) fn cmd_lmove(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 4 {
        return Reply::err("wrong number of arguments for 'lmove'");
    }
    let dir = |b: &[u8]| -> Option<bool> {
        match b.to_ascii_lowercase().as_slice() {
            b"left" => Some(true),
            b"right" => Some(false),
            _ => None,
        }
    };
    let (Some(src_left), Some(dst_left)) = (dir(&rest[2]), dir(&rest[3])) else {
        return Reply::err("syntax error");
    };
    let src = &rest[0];
    let dst = &rest[1];
    expire_if_due_indexed(h, src);
    let mut sitems = io(h).list_load(src);
    if sitems.is_empty() {
        return Reply::Bulk(None);
    }
    let elem = if src_left { sitems.remove(0) } else { sitems.pop().unwrap() };
    if sitems.is_empty() {
        // 源空了 → key 消失（Redis 语义）
        let _ = h.engine.remove(h.db_ns(), src);
    } else {
        let _ = io(h).list_store(src, &sitems);
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let mut ditems = io(h).list_load(dst);
    if dst_left {
        ditems.insert(0, elem.clone());
    } else {
        ditems.push(elem.clone());
    }
    let _ = io(h).list_store(dst, &ditems);
    Reply::Bulk(Some(elem))
}
