use super::*;
pub(crate) fn cmd_expire(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], ms: bool) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'expire'");
    }
    let key = &rest[0];
    let ttl = if ms {
        String::from_utf8_lossy(&rest[1]).parse::<u64>().ok()
    } else {
        String::from_utf8_lossy(&rest[1])
            .parse::<u64>()
            .ok()
            .map(|s| s.saturating_mul(1000))
    };
    let Some(ttl_ms) = ttl else {
        return Reply::err("value is not an integer or out of range");
    };
    // Redis 契约：键存在判定（string 值键或任一结构 TAG；STREAM 亦算）
    let key_exists = key_exists_any(h, key);
    // BATCH-146 广度差分：`EXPIRE k 0` / 负 ttl = **立即删除**（r8 实测返
    // 1 且键没了——此前 pks 返 0 拒收）。注意解析是 u64，负数在此已 err
    //（与 Redis 负数收窄语义近似；0 是唯一可表达的立即删形态）。
    if ttl_ms == 0 {
        if key_exists {
            let _ = h.engine.remove(h.db_ns(), key);
            for tag in [stru::TAG_HASH, stru::TAG_LIST, stru::TAG_SET, stru::TAG_ZSET] {
                let _ = io(h).shard_remove(tag, key);
            }
            ttl_drop(h, key);
            return Reply::Integer(1);
        }
        return Reply::Integer(0);
    }
    if !key_exists {
        return Reply::Integer(0);
    }
    let deadline = stru::now_ms().saturating_add(ttl_ms);
    match ttl_set(h, key, deadline) {
        Ok(()) => Reply::Integer(1),
        Err(e) if e.contains("WRONGTYPE") => Reply::raw_err(e),
        Err(e) => Reply::err(format!("expire failed: {e}")),
    }
}

/// 键存在判定（string 值键 + 五结构 TAG——cmd_ttl 同源口径，含 STREAM）。
pub(crate) fn key_exists_any(h: &crate::handlers::RespHandler, key: &[u8]) -> bool {
    h.engine.get(h.db_ns(), key).map(|v| v.is_some()).unwrap_or(false)
        || io(h).exists(stru::TAG_HASH, key)
        || io(h).exists(stru::TAG_LIST, key)
        || io(h).exists(stru::TAG_SET, key)
        || io(h).exists(stru::TAG_ZSET, key)
        || io(h).exists(stru::TAG_STREAM, key)
}

pub(crate) fn cmd_ttl(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], ms: bool) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'ttl'");
    }
    let key = &rest[0];
    // 先检查过期
    if expire_if_due_indexed(h, key) {
        return Reply::Integer(-2);
    }
    // Redis 契约：TTL 对不存在的 key 返回 -2（区别于无 TTL 的 -1）
    let key_exists = h.engine.get(h.db_ns(), key).map(|v| v.is_some()).unwrap_or(false)
        || io(h).exists(stru::TAG_HASH, key)
        || io(h).exists(stru::TAG_LIST, key)
        || io(h).exists(stru::TAG_SET, key)
        || io(h).exists(stru::TAG_ZSET, key);
    if !key_exists {
        return Reply::Integer(-2);
    }
    match ttl_remaining(h, key) {
        Some(deadline) => {
            let remaining = deadline.saturating_sub(stru::now_ms());
            if remaining == 0 {
                return Reply::Integer(if ms { -2 } else { -2 });
            }
            Reply::Integer(if ms {
                remaining as i64
            } else {
                (remaining / 1000) as i64
            })
        }
        None => Reply::Integer(-1),
    }
}

pub(crate) fn cmd_persist(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'persist'");
    }
    let key = &rest[0];
    match ttl_remaining(h, key) {
        Some(_) => {
            ttl_drop(h, key);
            Reply::Integer(1)
        }
        None => Reply::Integer(0),
    }
}

pub(crate) fn cmd_setex(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], ms: bool) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'setex'");
    }
    let key = &rest[0];
    let ttl = if ms {
        String::from_utf8_lossy(&rest[1]).parse::<u64>().ok()
    } else {
        String::from_utf8_lossy(&rest[1])
            .parse::<u64>()
            .ok()
            .map(|s| s.saturating_mul(1000))
    };
    let Some(ttl_ms) = ttl else {
        return Reply::err("value is not an integer or out of range");
    };
    let value = &rest[2];
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    if let Err(e) = h.engine.insert(h.db_ns(), key, value) {
        return Reply::err(format!("setex failed: {e:?}"));
    }
    let deadline = stru::now_ms().saturating_add(ttl_ms);
    match ttl_set(h, key, deadline) {
        Ok(()) => Reply::ok(),
        Err(e) if e.contains("WRONGTYPE") => Reply::raw_err(e),
        Err(e) => Reply::err(format!("setex failed: {e}")),
    }
}

/// key 是否存在（string 主键或任一结构键，不含 TTL 键）
pub(crate) fn key_exists(h: &crate::handlers::RespHandler, key: &[u8]) -> bool {
    h.engine.get(h.db_ns(), key).map(|v| v.is_some()).unwrap_or(false)
        || io(h).exists(stru::TAG_HASH, key)
        || io(h).exists(stru::TAG_LIST, key)
        || io(h).exists(stru::TAG_SET, key)
        || io(h).exists(stru::TAG_ZSET, key)
}

/// UNLINK key [key ...]：非阻塞删除语义别名（本引擎删除本就是同步廉价的，
/// 无异步卸载线程——诚实等价实现，复用 DEL 路径）
pub(crate) fn cmd_unlink(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    cmd_del_ttl_aware(h, rest)
}

/// TOUCH key [key ...]：触碰 key（做过期检查），返回存在的 key 数
pub(crate) fn cmd_touch(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'touch'");
    }
    let mut n = 0i64;
    for key in rest {
        expire_if_due_indexed(h, key);
        if key_exists(h, key) {
            n += 1;
        }
    }
    Reply::Integer(n)
}

/// GETDEL key（Redis 6.2）：取值并删除
pub(crate) fn cmd_getdel(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'getdel'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let v = h.engine.get(h.db_ns(), key).ok().flatten();
    let _ = cmd_del_ttl_aware(h, rest);
    Reply::Bulk(v)
}

/// RANDOMKEY：当前库任意 key（本引擎为确定性首键；Redis 是随机语义，
/// 差分对拍不适用，登记诚实降级）
pub(crate) fn cmd_randomkey(h: &crate::handlers::RespHandler) -> Reply {
    match user_visible_keys(h).into_iter().next() {
        Some(k) => Reply::Bulk(Some(k)),
        None => Reply::Bulk(None),
    }
}

/// FLUSHALL：清空全部 16 库（含内部键；TTL 索引整体清空——全库清空语义正确）
pub(crate) fn cmd_flushall(h: &crate::handlers::RespHandler) -> Reply {
    for ns in crate::handlers::DB_NS.iter() {
        if let Ok(pairs) = h.engine.iter(ns) {
            for (k, _) in pairs {
                let _ = h.engine.remove(ns, &k);
            }
        }
    }
    h.ttl_index.write().clear();
    h.ttl_any.store(false, std::sync::atomic::Ordering::Release);
    // BATCH-126：访问统计整体清空（全库清空语义）。
    h.mem.access_clear();
    Reply::ok()
}

/// EXPIRETIME/PEXPIRETIME key：绝对过期时间戳（秒/毫秒）。
/// -2 不存在 / -1 无 TTL / 其余 Unix 时间戳（Redis 7.0）
pub(crate) fn cmd_expiretime(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], ms: bool) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'expiretime'");
    }
    let key = &rest[0];
    if expire_if_due_indexed(h, key) {
        return Reply::Integer(-2);
    }
    if !key_exists(h, key) {
        return Reply::Integer(-2);
    }
    match ttl_remaining(h, key) {
        None => Reply::Integer(-1),
        Some(deadline) => Reply::Integer(if ms {
            deadline as i64
        } else {
            (deadline / 1000) as i64
        }),
    }
}

/// COPY source destination [DB n] [REPLACE]（Redis 6.2）：跨 key（可跨库）
/// 拷贝全部分量（string 主键 + 4 类结构 + TTL）。dst 存在且无 REPLACE → 0。
pub(crate) fn cmd_copy(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'copy'");
    }
    let src = &rest[0];
    let dst = &rest[1];
    let mut dst_ns_idx = h.db.load(std::sync::atomic::Ordering::Acquire);
    let mut replace = false;
    let mut i = 2;
    while i < rest.len() {
        match String::from_utf8_lossy(&rest[i]).to_lowercase().as_str() {
            "db" => {
                let Some(v) = rest.get(i + 1) else {
                    return Reply::err("syntax error");
                };
                match String::from_utf8_lossy(v).parse::<usize>() {
                    Ok(n) if n < crate::handlers::DB_NS.len() => dst_ns_idx = n as u8,
                    _ => return Reply::err("DB index is out of range"),
                }
                i += 2;
            }
            "replace" => {
                replace = true;
                i += 1;
            }
            _ => return Reply::err("syntax error"),
        }
    }
    expire_if_due_indexed(h, src);
    if !key_exists(h, src) {
        return Reply::Integer(0);
    }
    let src_ns = h.db_ns();
    let dst_ns = crate::handlers::DB_NS[dst_ns_idx as usize];
    // 目标库 ns 可能从未创建——先建（重复创建返回 NamespaceExists，忽略）
    let _ = h.engine.create_namespace(dst_ns);
    let sio = stru::StructureIo::new(&h.engine, src_ns);
    let dio = stru::StructureIo::new(&h.engine, dst_ns);
    // dst 存在且不允许覆盖 → 0（Redis 语义：失败不算错误）
    if dio.key_any_exists(dst) && !replace {
        return Reply::Integer(0);
    }
    // 逐分量拷贝：string 主键 + 4 类结构 + TTL
    if let Ok(Some(v)) = h.engine.get(src_ns, src) {
        let _ = h.engine.insert(dst_ns, dst, &v);
    }
    for tag in [stru::TAG_HASH, stru::TAG_LIST, stru::TAG_SET, stru::TAG_ZSET] {
        if let Some(b) = sio.load(tag, src) {
            let _ = dio.store(tag, dst, Some(&b));
        }
    }
    if let Some(d) = sio.ttl_load(src) {
        let _ = dio.ttl_store(dst, d);
    }
    Reply::Integer(1)
}

/// MOVE key db：把当前库的 key 整体迁到目标库。dst 库已有同名 key → 0；
/// src 不存在 → 0；同库 MOVE → 0（dst 视作已存在）。
pub(crate) fn cmd_move(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'move'");
    }
    let key = &rest[0];
    let Ok(db) = String::from_utf8_lossy(&rest[1]).parse::<usize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    if db >= crate::handlers::DB_NS.len() {
        return Reply::err("DB index is out of range");
    }
    expire_if_due_indexed(h, key);
    if !key_exists(h, key) {
        return Reply::Integer(0);
    }
    let src_ns = h.db_ns();
    let dst_ns = crate::handlers::DB_NS[db];
    if src_ns == dst_ns {
        return Reply::Integer(0);
    }
    // 目标库 ns 可能从未创建——先建（同上）
    let _ = h.engine.create_namespace(dst_ns);
    let sio = stru::StructureIo::new(&h.engine, src_ns);
    let dio = stru::StructureIo::new(&h.engine, dst_ns);
    if dio.key_any_exists(key) {
        return Reply::Integer(0);
    }
    // 整体迁移：rename 语义跨 ns（string 主键 + 4 类结构 + TTL）
    if let Ok(Some(v)) = h.engine.get(src_ns, key) {
        let _ = h.engine.insert(dst_ns, key, &v);
        let _ = h.engine.remove(src_ns, key);
    }
    for tag in [stru::TAG_HASH, stru::TAG_LIST, stru::TAG_SET, stru::TAG_ZSET, stru::TAG_TTL, stru::TAG_STREAM, stru::TAG_SGROUP] {
        if let Some(b) = sio.load(tag, key) {
            let _ = dio.store(tag, key, Some(&b));
            let _ = sio.store(tag, key, None);
        }
    }
    Reply::Integer(1)
}

/// EXPIREAT/PEXPIREAT key unix_ts（秒/毫秒）：绝对时间戳过期（BATCH-146
/// 广度差分补命令面）。语义复用 cmd_expire 的键判定/立即删/回落路径——
/// 把时间戳换算成相对 ttl 后走同一核心。过去时间戳 = 立即删（Redis 同款）。
pub(crate) fn cmd_expireat(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], ms: bool) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'expireat'");
    }
    let Ok(ts) = String::from_utf8_lossy(&rest[1]).parse::<u64>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let now = stru::now_ms();
    let deadline = if ms { ts } else { ts.saturating_mul(1000) };
    // 相对化成毫秒 ttl 走 cmd_expire 同一核心（0/过去 → 立即删语义）
    let ttl_ms = deadline.saturating_sub(now);
    let mut args = vec![rest[0].clone()];
    // 注意：cmd_expire 的秒形会 ×1000——这里已是毫秒，借 pexpire 臂
    args.push(ttl_ms.to_string().into_bytes());
    cmd_expire(h, &args, true)
}
