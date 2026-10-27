use super::*;
pub(crate) fn cmd_hset(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 3 || rest.len() % 2 == 0 {
        return Reply::err("wrong number of arguments for 'hset'");
    }
    let key = &rest[0];
    if check_not_reserved(key).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    // BATCH-146：hset_mixed 是 Option 链路（闸门 Err 被吞 None）——写前
    // 在命令层显式闸（差分实测：string 键上 HSET 曾报 internal error）
    if let Err(e) = wrongtype_if_present(h, key, crate::structures::TAG_HASH) {
        return e;
    }
    // plan47 W3：单 field 对走摊平点写 O(1)（member key 直写引擎）；
    // 多 field 对（HMSET 形态）保持整读写——批量摊薄后整写成本可接受，
    // 且多 field 可能跨 chunk，逐对增量反而多轮读。
    if rest.len() == 3 {
        return match io(h).hset_mixed(key, &rest[1], &rest[2]) {
            Some(added) => Reply::Integer(added),
            None => Reply::err("hset failed: internal error"),
        };
    }
    let mut map = io(h).hash_load(key);
    let mut added = 0i64;
    for pair in rest[1..].chunks(2) {
        let field = &pair[0];
        let value = &pair[1];
        match map.iter_mut().find(|(f, _)| f == field) {
            Some(slot) => slot.1 = value.clone(),
            None => {
                map.push((field.clone(), value.clone()));
                added += 1;
            }
        }
    }
    match io(h).hash_store(key, &map) {
        Ok(()) => Reply::Integer(added),
        Err(e) if e.contains("WRONGTYPE") => Reply::raw_err(e),
        Err(e) => Reply::err(format!("hset failed: {e}")),
    }
}

pub(crate) fn cmd_hget(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'hget'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // BATCH-146：string 值键/异 TAG 键报 WRONGTYPE（差分实测曾静默返空）
    if let Err(e) = wrongtype_if_present(h, key, crate::structures::TAG_HASH) {
        return e;
    }
    // plan47 W3：摊平点读 O(1)（member key 直查引擎哈希索引）
    match io(h).hget_mixed(key, &rest[1]) {
        Some(v) => Reply::Bulk(Some(v)),
        None => Reply::Bulk(None),
    }
}

pub(crate) fn cmd_hdel(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'hdel'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // plan47 W3：摊平点删 O(1)/项
    match io(h).hdel_mixed(key, &rest[1..].to_vec()) {
        Some(removed) => Reply::Integer(removed),
        None => Reply::err("hdel failed: internal error"),
    }
}

pub(crate) fn cmd_hgetall(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'hgetall'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // plan47 W3：hash_load 已是合并读（注册表清单 + member key 值优先，
    // 见 structures.rs hash_load 注释）——直接用返回值，不再逐 field
    // hget_mixed 二次点查（曾双层合并：枚举引擎读翻倍，纯浪费）。
    // 29-🟠-10：纯读枚举切 hash_load_view——注册表干净时零点查快路径。
    let map = io(h).hash_load_view(key);
    let mut items = Vec::with_capacity(map.len() * 2);
    for (f, v) in map {
        items.push(Reply::Bulk(Some(f)));
        items.push(Reply::Bulk(Some(v)));
    }
    Reply::Array(items)
}

pub(crate) fn cmd_hlen(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'hlen'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // plan47 W3：计数器 O(1)（旧数据 fallback 注册表 + 读时校准）
    Reply::Integer(io(h).hlen_mixed(key) as i64)
}

/// HMGET key field [field ...]：批量返 field 值（missing → nil bulk）。
pub(crate) fn cmd_hmget(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'hmget'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let map = io(h).hash_load_view(key);
    let out: Vec<Reply> = rest[1..]
        .iter()
        .map(|f| match map.iter().find(|(k, _)| k == f) {
            Some((_, v)) => Reply::Bulk(Some(v.clone())),
            None => Reply::Bulk(None),
        })
        .collect();
    Reply::Array(out)
}

/// HSETNX key field value：field 不存在时设值（返 1），已存在返 0。
pub(crate) fn cmd_hsetnx(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'hsetnx'");
    }
    let (k, f, v) = (&rest[0], &rest[1], &rest[2]);
    if check_not_reserved(k).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    // plan47 W3：摊平路径 O(1)（member key 存在性 + 直写）
    match io(h).hsetnx_mixed(k, f, v) {
        Some(written) => Reply::Integer(written),
        None => Reply::err("hsetnx failed: internal error"),
    }
}

/// HINCRBYFLOAT key field increment：浮点累加 + 返 bulk（Redis 格式）。
/// result NaN/Inf 报错（Redis 同款）。
pub(crate) fn cmd_hincrbyfloat(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'hincrbyfloat'");
    }
    let (k, f, inc_raw) = (&rest[0], &rest[1], &rest[2]);
    if check_not_reserved(k).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let Ok(inc) = std::str::from_utf8(inc_raw).unwrap_or("").parse::<f64>() else {
        return Reply::err("value is not a float");
    };
    if inc.is_nan() {
        return Reply::err("value is not a float");
    }
    let mut map = io(h).hash_load(k);
    let new_val = match map.iter_mut().find(|(kf, _)| kf == f) {
        Some(slot) => {
            slot.1 = format!(
                "{}",
                std::str::from_utf8(&slot.1)
                    .unwrap_or("0")
                    .parse::<f64>()
                    .unwrap_or(0.0)
                    + inc
            )
            .into_bytes();
            slot.1.clone()
        }
        None => {
            let bytes = inc.to_string().into_bytes();
            map.push((f.clone(), bytes.clone()));
            bytes
        }
    };
    if std::str::from_utf8(&new_val)
        .unwrap_or("")
        .parse::<f64>()
        .unwrap_or(f64::NAN)
        .is_nan()
    {
        return Reply::err("increment would produce NaN");
    }
    match io(h).hash_store(k, &map) {
        Ok(()) => Reply::Bulk(Some(new_val)),
        Err(e) if e.contains("WRONGTYPE") => Reply::raw_err(e),
        Err(e) => Reply::err(format!("hincrbyfloat failed: {e}")),
    }
}

pub(crate) fn cmd_hkeys(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'hkeys'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    Reply::Array(io(h).hash_load_view(key).into_iter().map(|(f, _)| Reply::Bulk(Some(f))).collect())
}

pub(crate) fn cmd_hvals(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'hvals'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    Reply::Array(io(h).hash_load_view(key).into_iter().map(|(_, v)| Reply::Bulk(Some(v))).collect())
}

pub(crate) fn cmd_hexists(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'hexists'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // plan47 W3：摊平点判 O(1)
    Reply::Integer(io(h).hexists_mixed(key, &rest[1]) as i64)
}

pub(crate) fn cmd_hincrby(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        // Redis 报错文案带 " command" 尾缀（对拍实测）
        return Reply::err("wrong number of arguments for 'hincrby' command");
    }
    let key = &rest[0];
    let field = &rest[1];
    let Ok(delta) = String::from_utf8_lossy(&rest[2]).parse::<i64>() else {
        return Reply::err("value is not an integer or out of range");
    };
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    // plan47 W3：摊平路径 O(1)（member key 读改写）
    match io(h).hincrby_mixed(key, field, delta) {
        Some(Ok(new)) => Reply::Integer(new),
        Some(Err(msg)) => Reply::err(&msg),
        None => Reply::err("hincrby failed: internal error"),
    }
}

/// HSTRLEN key field：field 值的字节长度（field 不存在 → 0）
pub(crate) fn cmd_hstrlen(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'hstrlen'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let map = io(h).hash_load_view(key);
    Reply::Integer(
        map.iter()
            .find(|(f, _)| f == &rest[1])
            .map(|(_, v)| v.len())
            .unwrap_or(0) as i64,
    )
}

/// HMSET key field value [field value ...]：HSET 的旧版别名（返回 OK 而非计数）
pub(crate) fn cmd_hmset(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 3 || rest.len() % 2 == 0 {
        return Reply::err("wrong number of arguments for 'hmset'");
    }
    match cmd_hset(h, rest) {
        Reply::Integer(_) => Reply::ok(),
        other => other,
    }
}

/// HSCAN key cursor [MATCH pattern] [COUNT count]：field/v 平铺
pub(crate) fn cmd_hscan(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    struct_scan_cmd(h, rest, "hscan", StructScanKind::Hash)
}
