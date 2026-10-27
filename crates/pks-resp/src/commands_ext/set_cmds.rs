use super::*;
pub(crate) fn cmd_sadd(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'sadd'");
    }
    let key = &rest[0];
    if check_not_reserved(key).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let mut set = io(h).set_load(key);
    let mut added = 0i64;
    for member in &rest[1..] {
        if set.insert(member.clone()) {
            added += 1;
        }
    }
    match io(h).set_store(key, &set) {
        Ok(()) => Reply::Integer(added),
        Err(e) if e.contains("WRONGTYPE") => Reply::raw_err(e),
        Err(e) => Reply::err(format!("sadd failed: {e}")),
    }
}

pub(crate) fn cmd_srem(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'srem'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let mut set = io(h).set_load(key);
    let before = set.len();
    for member in &rest[1..] {
        set.remove(member);
    }
    let removed = (before - set.len()) as i64;
    if let Err(e) = io(h).set_store(key, &set) {
        return Reply::err(format!("srem failed: {e}"));
    }
    Reply::Integer(removed)
}

pub(crate) fn cmd_smembers(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'smembers'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    Reply::Array(io(h).set_load(key).into_iter().map(|m| Reply::Bulk(Some(m))).collect())
}

pub(crate) fn cmd_sismember(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'sismember'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    Reply::Integer(io(h).set_load(key).contains(&rest[1]) as i64)
}

pub(crate) fn cmd_scard(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'scard'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    Reply::Integer(io(h).set_load(key).len() as i64)
}

/// SINTER/SUNION/SDIFF key [key ...]：集合运算。空集语义正确（空参与集 = 空）。
/// 不存在的 key 视作空集。计算走 set_op_compute（A.20 拆出，*STORE 复用）。
pub(crate) fn set_op(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], op: u8) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'sinter|sunion|sdiff'");
    }
    let result = set_op_compute(h, rest, op);
    let mut out: Vec<Vec<u8>> = result.into_iter().collect();
    out.sort();
    Reply::Array(out.into_iter().map(|k| Reply::Bulk(Some(k))).collect())
}

pub(crate) fn cmd_sinter(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    set_op(h, rest, 0)
}

pub(crate) fn cmd_sunion(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    set_op(h, rest, 1)
}

pub(crate) fn cmd_sdiff(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    set_op(h, rest, 2)
}

/// 集合运算内核（set_op 的计算拆出，*STORE 与 SINTERCARD 复用）
pub(crate) fn set_op_compute(
    h: &crate::handlers::RespHandler,
    keys: &[Vec<u8>],
    op: u8,
) -> std::collections::HashSet<Vec<u8>> {
    let mut sets: Vec<std::collections::HashSet<Vec<u8>>> = keys
        .iter()
        .map(|k| {
            expire_if_due_indexed(h, k);
            io(h).set_load(k)
        })
        .collect();
    match op {
        0 => {
            if sets.is_empty() {
                return Default::default();
            }
            let first = sets.remove(0);
            first
                .into_iter()
                .filter(|e| sets.iter().all(|s| s.contains(e)))
                .collect()
        }
        1 => {
            let mut acc = std::collections::HashSet::new();
            for s in sets {
                acc.extend(s);
            }
            acc
        }
        _ => {
            if sets.is_empty() {
                return Default::default();
            }
            let mut acc = sets.remove(0);
            for s in sets {
                for e in s {
                    acc.remove(&e);
                }
            }
            acc
        }
    }
}

pub(crate) fn sorted_set_items(s: std::collections::HashSet<Vec<u8>>) -> Vec<Vec<u8>> {
    let mut v: Vec<Vec<u8>> = s.into_iter().collect();
    v.sort();
    v
}

/// SINTERSTORE/SUNIONSTORE/SDIFFSTORE dst key [key ...]：运算结果存入 dst
///（空结果 → dst key 消失，Redis 语义）
pub(crate) fn cmd_set_op_store(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], op: u8) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'sinterstore'");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let result = set_op_compute(h, &rest[1..], op);
    let n = result.len() as i64;
    match io(h).set_store(&rest[0], &result) {
        Ok(()) => Reply::Integer(n),
        Err(e) if e.contains("WRONGTYPE") => Reply::raw_err(e),
        Err(e) => Reply::err(format!("store failed: {e}")),
    }
}

/// SMOVE source destination member：移动集合成员。src 无此成员 → 0（不动 dst）
pub(crate) fn cmd_smove(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'smove'");
    }
    let (src, dst, member) = (&rest[0], &rest[1], &rest[2]);
    expire_if_due_indexed(h, src);
    let mut sset = io(h).set_load(src);
    if !sset.remove(member) {
        return Reply::Integer(0);
    }
    // 移除后空集 → src key 消失（Redis 语义）
    if let Err(e) = io(h).set_store(src, &sset) {
        return Reply::err(format!("smove failed: {e}"));
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let mut dset = io(h).set_load(dst);
    dset.insert(member.clone());
    if let Err(e) = io(h).set_store(dst, &dset) {
        return Reply::err(format!("smove failed: {e}"));
    }
    Reply::Integer(1)
}

/// SMISMEMBER key member [member ...]：批量存在性（0/1 数组）
pub(crate) fn cmd_smismember(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'smismember'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let set = io(h).set_load(key);
    Reply::Array(
        rest[1..]
            .iter()
            .map(|m| Reply::Integer(if set.contains(m) { 1 } else { 0 }))
            .collect(),
    )
}

/// SRANDMEMBER key [count]：确定性取"随机"成员（本引擎按字典序取，Redis
/// 是真随机——诚实降级登记 plan43，单端语义正确）。
/// count 缺省 → 单成员；正 count → 去重前 N；负 count → 循环取 |count| 个
///（保留 Redis"可能重复"的形态语义）。
pub(crate) fn cmd_srandmember(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() || rest.len() > 2 {
        return Reply::err("wrong number of arguments for 'srandmember'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let items = sorted_set_items(io(h).set_load(key));
    match rest.get(1) {
        None => match items.into_iter().next() {
            Some(k) => Reply::Bulk(Some(k)),
            None => Reply::Bulk(None),
        },
        Some(c) => {
            let Ok(n) = String::from_utf8_lossy(c).parse::<isize>() else {
                return Reply::err("value is not an integer or out of range");
            };
            let out: Vec<Vec<u8>> = if n >= 0 {
                items.into_iter().take(n as usize).collect()
            } else {
                let need = n.unsigned_abs();
                (0..need).map(|i| items[i as usize % items.len()].clone()).collect()
            };
            Reply::Array(out.into_iter().map(|k| Reply::Bulk(Some(k))).collect())
        }
    }
}

/// SPOP key [count]：移除并返回成员（确定性取字典序首部；诚实降级同上）
pub(crate) fn cmd_spop(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() || rest.len() > 2 {
        return Reply::err("wrong number of arguments for 'spop'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let mut set = io(h).set_load(key);
    if set.is_empty() {
        return match rest.get(1) {
            Some(_) => Reply::Array(vec![]),
            None => Reply::Bulk(None),
        };
    }
    let items = sorted_set_items(set.clone());
    match rest.get(1) {
        None => {
            let pick = items[0].clone();
            set.remove(&pick);
            let _ = io(h).set_store(key, &set);
            Reply::Bulk(Some(pick))
        }
        Some(c) => {
            let Ok(n) = String::from_utf8_lossy(c).parse::<usize>() else {
                return Reply::err("value is not an integer or out of range");
            };
            let picks: Vec<Vec<u8>> = items.into_iter().take(n).collect();
            for p in &picks {
                set.remove(p);
            }
            let _ = io(h).set_store(key, &set);
            Reply::Array(picks.into_iter().map(|k| Reply::Bulk(Some(k))).collect())
        }
    }
}

/// SSCAN key cursor [MATCH pattern] [COUNT count]：成员平铺
pub(crate) fn cmd_sscan(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    struct_scan_cmd(h, rest, "sscan", StructScanKind::Set)
}
