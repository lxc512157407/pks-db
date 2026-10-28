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
        Ok(()) => {
            notify_list_write(h, key);
            Reply::Integer(items.len() as i64)
        }
        Err(e) if e.contains("WRONGTYPE") => Reply::raw_err(e),
        Err(e) if e.contains("WRONGTYPE") => Reply::raw_err(e),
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
        Ok(()) => {
            notify_list_write(h, key);
            Reply::Integer(items.len() as i64)
        }
        Err(e) if e.contains("WRONGTYPE") => Reply::raw_err(e),
        Err(e) if e.contains("WRONGTYPE") => Reply::raw_err(e),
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
    // BATCH-146：string 值键/异 TAG 键报 WRONGTYPE（差分实测曾静默返空数组）
    if let Err(e) = wrongtype_if_present(h, key, crate::structures::TAG_LIST) {
        return e;
    }
    // A.16 List 收尾：区间读 O(范围)，不再整表 load（list_range 内部处理负索引/越界）
    let Ok(start) = String::from_utf8_lossy(&rest[1]).parse::<i64>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let Ok(stop) = String::from_utf8_lossy(&rest[2]).parse::<i64>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let items = io(h).list_range(key, start, stop);
    Reply::Array(items.iter().map(|v| Reply::Bulk(Some(v.clone()))).collect())
}

pub(crate) fn cmd_llen(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'llen'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    Reply::Integer(io(h).list_len(key) as i64)
}

pub(crate) fn cmd_lindex(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'lindex'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // A.16 List 收尾：单点读 O(1)，不再整表 load（list_range 处理负索引/越界）
    let Ok(idx) = String::from_utf8_lossy(&rest[1]).parse::<i64>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let items = io(h).list_range(key, idx, idx);
    if items.is_empty() {
        Reply::Bulk(None)
    } else {
        Reply::Bulk(Some(items[0].clone()))
    }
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
        Err(e) if e.contains("WRONGTYPE") => Reply::raw_err(e),
        Err(e) => Reply::err(format!("lset failed: {e}")),
    }
}

/// LINSERT key BEFORE|AFTER pivot value：在 pivot 之前/后插入 value。
/// pivot 不存在返 **-1**（r8 实测；BATCH-146 广度差分曾返 0）；键不存在
/// 返 0；成功返新 list 长度。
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
        // 键存在但 pivot 不在 → -1；键不存在 → 0（r8 实测两态）
        return if io(h).exists(crate::structures::TAG_LIST, key) {
            Reply::Integer(-1)
        } else {
            Reply::Integer(0)
        };
    };
    let mut items = items;
    let insert_at = if pos < 0 { i } else { i + 1 };
    items.insert(insert_at, value);
    match io(h).list_store(key, &items) {
        Ok(()) => {
            notify_list_write(h, key);
            Reply::Integer(items.len() as i64)
        }
        Err(e) if e.contains("WRONGTYPE") => Reply::raw_err(e),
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
        Err(e) if e.contains("WRONGTYPE") => Reply::raw_err(e),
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
        Ok(()) => {
            notify_list_write(h, key);
            Reply::Integer(items.len() as i64)
        }
        Err(e) if e.contains("WRONGTYPE") => Reply::raw_err(e),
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
    notify_list_write(h, dst);
    Reply::Bulk(Some(elem))
}

// ==================== BATCH-131：阻塞弹出（BLPOP/BRPOP）====================

/// BATCH-131：列表写入后唤醒该 key 上的阻塞等待者（db = 连接当前库）。
fn notify_list_write(h: &crate::handlers::RespHandler, key: &[u8]) {
    let db = h.db.load(std::sync::atomic::Ordering::Acquire);
    crate::blocking::list_notify_one(db, key);
}



/// 尝试从 `key` 弹出一个元素（left=头部/right=尾部）；空/不存在 → None。
/// 惰性过期先行（与 LPOP 同口径）。BLPOP 的轮询与 dispatch 非阻塞 fallback 共用。
pub(crate) fn try_pop_one(
    h: &crate::handlers::RespHandler,
    key: &[u8],
    left: bool,
) -> Option<Vec<u8>> {
    expire_if_due_indexed(h, key);
    let mut items = io(h).list_load(key);
    if items.is_empty() {
        return None;
    }
    let popped = if left { items.remove(0) } else { items.pop().unwrap() };
    let _ = io(h).list_store(key, &items);
    Some(popped)
}

/// 按 keys 顺序弹第一个非空列表 → `[key, value]`；全空 → None。
fn pop_first_nonempty(
    h: &crate::handlers::RespHandler,
    keys: &[Vec<u8>],
    left: bool,
) -> Option<Reply> {
    for key in keys {
        if let Some(v) = try_pop_one(h, key, left) {
            return Some(Reply::Array(vec![
                Reply::Bulk(Some(key.clone())),
                Reply::Bulk(Some(v)),
            ]));
        }
    }
    None
}

/// 解析阻塞弹出参数：`key [key...] timeout`（timeout 秒，允许小数；0 = 永久）。
/// 返回 (keys, timeout_ms)。
pub(crate) fn parse_blpop_args(
    name: &str,
    rest: &[Vec<u8>],
) -> Result<(Vec<Vec<u8>>, Option<u64>), Reply> {
    if rest.len() < 2 {
        return Err(Reply::err(format!(
            "wrong number of arguments for '{name}'"
        )));
    }
    let timeout_str = String::from_utf8_lossy(rest.last().unwrap()).into_owned();
    let secs: f64 = timeout_str
        .parse()
        .map_err(|_| Reply::err("timeout is not a float or out of range"))?;
    if !secs.is_finite() || secs < 0.0 {
        return Err(Reply::err("timeout is negative"));
    }
    let ms = if secs == 0.0 {
        None // 永久阻塞
    } else {
        Some((secs * 1000.0).ceil() as u64)
    };
    Ok((rest[..rest.len() - 1].to_vec(), ms))
}

/// dispatch 侧非阻塞形态（`MULTI`/`EXEC` 内与未经 serve 异步拦截的路径）：
/// 立即尝试，全空回 `NullArray`（Redis：事务内 BLPOP 不阻塞，超时即 nil）。
pub(crate) fn cmd_blpop_nb(
    h: &crate::handlers::RespHandler,
    name: &str,
    rest: &[Vec<u8>],
) -> Reply {
    let (keys, _) = match parse_blpop_args(name, rest) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    pop_first_nonempty(h, &keys, name == "blpop").unwrap_or(Reply::NullArray)
}

/// 阻塞弹出体（serve 层异步路径调用）：立即尝试 → 空则等待 key 通知/超时 → 重试。
///
/// 通知机制：`crate::blocking::list_notify` 每 key 一个 `tokio::sync::Notify`；
/// 写侧（push 族）`notify_one()`（无等待者时留 permit，避免「先写后等」丢唤醒）；
/// 本函数弹中一个后**再补一次** `notify_one()`——链式唤醒其余等待者（同 key
/// 多条排队时第二条不必等新 push）。
pub(crate) async fn blpop_wait(
    h: &crate::handlers::RespHandler,
    name: &str,
    rest: &[Vec<u8>],
) -> Reply {
    let (keys, timeout_ms) = match parse_blpop_args(name, rest) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let left = name == "blpop";
    let db = h.db.load(std::sync::atomic::Ordering::Acquire);
    let start = std::time::Instant::now();
    loop {
        if let Some(reply) = pop_first_nonempty(h, &keys, left) {
            // 链式唤醒：本 key 可能还有元素 / 还有等待者
            for key in &keys {
                crate::blocking::list_notify_one(db, key);
            }
            return reply;
        }
        let Some(ms) = timeout_ms else {
            // 永久阻塞：等任一 key 的通知
            crate::blocking::wait_any(db, &keys).await;
            continue;
        };
        let elapsed = start.elapsed().as_millis() as u64;
        if elapsed >= ms {
            return Reply::NullArray;
        }
        let remain = std::time::Duration::from_millis(ms - elapsed);
        if tokio::time::timeout(remain, crate::blocking::wait_any(db, &keys))
            .await
            .is_err()
        {
            return Reply::NullArray;
        }
    }
}

/// LPOS key element [RANK r] [COUNT n] [MAXLEN m]：元素位置查询
/// （BATCH-146 广度差分补命令面）。r8 语义：默认首个匹配下标；不存在
/// 返 nil；RANK 负 = 从尾数；COUNT 返回多位置数组；MAXLEN 限制扫描深度。
/// 实现收敛面：RANK/COUNT 支持，MAXLEN 接受并按扫描上限处理。
pub(crate) fn cmd_lpos(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'lpos'");
    }
    let key = &rest[0];
    let element = &rest[1];
    expire_if_due_indexed(h, key);
    // 参数解析：RANK/COUNT/MAXLEN（大小写不敏感，无值报错）
    let mut rank: i64 = 1;
    let mut count: Option<i64> = None;
    let mut maxlen: Option<usize> = None;
    let mut i = 2usize;
    let arg_err = "syntax error";
    while i < rest.len() {
        let opt = String::from_utf8_lossy(&rest[i]).to_lowercase();
        let Some(v) = rest.get(i + 1) else {
            return Reply::err(arg_err);
        };
        match opt.as_str() {
            "rank" => {
                let Ok(r) = String::from_utf8_lossy(v).parse::<i64>() else {
                    return Reply::err("value is not an integer or out of range");
                };
                if r == 0 {
                    return Reply::err("RANK can't be zero");
                }
                rank = r;
            }
            "count" => {
                let Ok(c) = String::from_utf8_lossy(v).parse::<i64>() else {
                    return Reply::err("value is not an integer or out of range");
                };
                if c < 0 {
                    return Reply::err("COUNT can't be negative");
                }
                count = Some(c);
            }
            "maxlen" => {
                let Ok(m) = String::from_utf8_lossy(v).parse::<i64>() else {
                    return Reply::err("value is not an integer or out of range");
                };
                if m < 0 {
                    return Reply::err("MAXLEN can't be negative");
                }
                maxlen = Some(m as usize);
            }
            _ => return Reply::err(arg_err),
        }
        i += 2;
    }
    let items = io(h).list_load(key);
    let limit = maxlen.unwrap_or(items.len()).min(items.len());
    // 收集匹配下标（按扫描方向）
    let mut hits: Vec<i64> = Vec::new();
    if rank > 0 {
        for (idx, e) in items.iter().enumerate().take(limit) {
            if e == element {
                hits.push(idx as i64);
            }
        }
    } else {
        for (idx, e) in items.iter().enumerate().take(limit).rev() {
            if e == element {
                hits.push(idx as i64);
            }
        }
    }
    // RANK 选第 |rank| 个匹配
    let pick = rank.unsigned_abs() as usize;
    match count {
        None => match hits.get(pick.saturating_sub(1)) {
            Some(&pos) => Reply::Integer(pos),
            None => Reply::Bulk(None), // 无匹配 → nil（r8 同款）
        },
        Some(c) => {
            let start = if rank > 0 { pick - 1 } else { 0 };
            let out: Vec<Reply> = hits
                .iter()
                .skip(start)
                .take(c as usize)
                .map(|&p| Reply::Integer(p))
                .collect();
            Reply::Array(out)
        }
    }
}
