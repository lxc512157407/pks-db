use super::*;
pub(crate) fn cmd_zadd(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 3 || rest.len() % 2 != 1 {
        return Reply::err("wrong number of arguments for 'zadd'");
    }
    let key = &rest[0];
    if check_not_reserved(key).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    // BATCH-146：score 校验**先于** WRONGTYPE 闸（差分实测顺序面：真
    // Redis 对 `ZADD <string键> nan s` 报 not a valid float 而非
    // WRONGTYPE——参数校验在键类型检查之前）。nan 能被 Rust parse 成功
    // 但 Redis 拒收，显式拒。
    for pair in rest[1..].chunks(2) {
        let score_str = String::from_utf8_lossy(&pair[0]);
        match score_str.parse::<f64>() {
            Ok(s) if s.is_nan() => return Reply::err("value is not a valid float"),
            Ok(_) => {}
            Err(_) => return Reply::err("value is not a valid float"),
        }
    }
    // BATCH-146：zadd_mixed 是 Option 链路（闸门 Err 被吞 None）——写前
    // 命令层显式闸（差分实测：string 键上 ZADD 曾报 internal error）
    if let Err(e) = wrongtype_if_present(h, key, crate::structures::TAG_ZSET) {
        return e;
    }
    // plan47 W3：单 score/member 对走摊平点写 O(1)（member key + 计数器）；
    // 多对保持整读写（排序语义由 zset_load/store 统一保证）。
    if rest.len() == 3 {
        let score_str = String::from_utf8_lossy(&rest[1]);
        let score = score_str.parse::<f64>().unwrap();
        return match io(h).zadd_mixed(key, score, &rest[2]) {
            Some(added) => Reply::Integer(added),
            None => Reply::err("zadd failed: internal error"),
        };
    }
    let mut items = io(h).zset_load(key);
    let mut added = 0i64;
    for pair in rest[1..].chunks(2) {
        let score_str = String::from_utf8_lossy(&pair[0]);
        let score = score_str.parse::<f64>().unwrap(); // 前置批量校验已滤非法/nan
        let member = pair[1].clone();
        match items.iter_mut().find(|(_, m)| *m == member) {
            Some(slot) => {
                slot.0 = score;
            }
            None => {
                items.push((score, member));
                added += 1;
            }
        }
    }
    // zset_load 已排序
    match io(h).zset_store(key, &items) {
        Ok(()) => Reply::Integer(added),
        Err(e) if e.contains("WRONGTYPE") => Reply::raw_err(e),
        Err(e) => Reply::err(format!("zadd failed: {e}")),
    }
}

pub(crate) fn cmd_zrange(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 && rest.len() != 4 {
        return Reply::err("wrong number of arguments for 'zrange'");
    }
    let withscores = match rest.len() {
        3 => false,
        // WITHSCORES 是第 4 参数唯一合法值
        _ => {
            if String::from_utf8_lossy(&rest[3]).to_lowercase() == "withscores" {
                true
            } else {
                return Reply::err("syntax error");
            }
        }
    };
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let Ok(start) = String::from_utf8_lossy(&rest[1]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let Ok(stop) = String::from_utf8_lossy(&rest[2]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    // plan56 P1 分块树 + 树分派补齐：rank_slice 只物化页本身（收口"留作
    // 后续"——原 flatten() 拷整树再切 10 个是 O(N) 税）；负下标归一走
    // normalize_rank_range（修复 len 越界负值 as usize 回绕 panic）。
    let page: Vec<(f64, Vec<u8>)> = match io(h).zset_sorted_view(key) {
        Some(tree) => {
            let (s, e) = stru::normalize_rank_range(start, stop, tree.total);
            if s >= e {
                return Reply::Array(vec![]);
            }
            tree.rank_slice(s, e)
        }
        None => {
            let items = io(h).zset_load_view(key);
            let (s, e) = stru::normalize_rank_range(start, stop, items.len());
            if s >= e {
                return Reply::Array(vec![]);
            }
            items[s..e].to_vec()
        }
    };
    // ZRANGE 默认不返回 score，用 WITHSCORES 参数才返回（member/score 平铺）
    let mut out = Vec::new();
    for (score, m) in &page {
        out.push(Reply::Bulk(Some(m.clone())));
        if withscores {
            out.push(Reply::Bulk(Some(score.to_string().into_bytes())));
        }
    }
    Reply::Array(out)
}

pub(crate) fn cmd_zrevrange(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 && rest.len() != 4 {
        return Reply::err("wrong number of arguments for 'zrevrange'");
    }
    let withscores = match rest.len() {
        3 => false,
        _ => {
            if String::from_utf8_lossy(&rest[3]).to_lowercase() == "withscores" {
                true
            } else {
                return Reply::err("syntax error");
            }
        }
    };
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let Ok(start) = String::from_utf8_lossy(&rest[1]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let Ok(stop) = String::from_utf8_lossy(&rest[2]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    // plan56 树分派补齐：降序页 = 升序 rank_slice 窗口反转。降序下标 i
    // ↔ 升序位 len-1-i → 窗口 [len-e, len-s)；页反转得降序（O(page)，原
    // flatten() 整树拷贝+reverse 是 O(N) 税）；负下标归一同 zrange。
    let mut page: Vec<(f64, Vec<u8>)> = match io(h).zset_sorted_view(key) {
        Some(tree) => {
            let (s, e) = stru::normalize_rank_range(start, stop, tree.total);
            if s >= e {
                return Reply::Array(vec![]);
            }
            tree.rank_slice(tree.total - e, tree.total - s)
        }
        None => {
            let items = io(h).zset_load_view(key);
            let (s, e) = stru::normalize_rank_range(start, stop, items.len());
            if s >= e {
                return Reply::Array(vec![]);
            }
            items[items.len() - e..items.len() - s].to_vec()
        }
    };
    page.reverse();
    let mut out = Vec::new();
    for (score, m) in &page {
        out.push(Reply::Bulk(Some(m.clone())));
        if withscores {
            out.push(Reply::Bulk(Some(score.to_string().into_bytes())));
        }
    }
    Reply::Array(out)
}

pub(crate) fn cmd_zscore(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'zscore'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // plan47 W3：摊平点读 O(1)（member key 存 f64 bits；miss fallback 注册表）
    if let Some(s) = io(h).zscore_mixed(key, &rest[1]) {
        return Reply::Bulk(Some(s.to_string().into_bytes()));
    }
    // fallback：旧数据/整写路径（无 member key）——注册表里找
    match io(h).zset_load(key).iter().find(|(_, m)| m == &rest[1]) {
        Some((score, _)) => Reply::Bulk(Some(score.to_string().into_bytes())),
        None => Reply::Bulk(None),
    }
}

pub(crate) fn cmd_zcard(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'zcard'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // plan47 W3：计数器 O(1)（旧数据 fallback 注册表 + 读时校准）
    Reply::Integer(io(h).zcard_mixed(key) as i64)
}

pub(crate) fn cmd_zrem(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'zrem'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // plan47 W3：摊平点删 O(1)/项
    match io(h).zrem_mixed(key, &rest[1..].to_vec()) {
        Some(removed) => Reply::Integer(removed),
        None => Reply::err("zrem failed: internal error"),
    }
}

/// 分数边界解析（ZRANGEBYSCORE/ZCOUNT 共用）："5" 闭 / "(5" 开 /
/// "-inf"/"+inf"/"inf"（大小写不敏感）。返回 (值, 是否开区间)。
pub(crate) fn parse_score_bound(s: &[u8]) -> Option<(f64, bool)> {
    let text = String::from_utf8_lossy(s);
    let (exclusive, rest) = match text.strip_prefix('(') {
        Some(r) => (true, r),
        None => (false, text.as_ref()),
    };
    let v = match rest.to_ascii_lowercase().as_str() {
        "inf" | "+inf" => f64::INFINITY,
        "-inf" => f64::NEG_INFINITY,
        _ => rest.parse::<f64>().ok()?,
    };
    if v.is_nan() {
        None
    } else {
        Some((v, exclusive))
    }
}

/// score 是否落在 [min, max]（开区间按 exclusive 收紧）
pub(crate) fn score_in_range(score: f64, min: (f64, bool), max: (f64, bool)) -> bool {
    let lo = if min.1 { score > min.0 } else { score >= min.0 };
    let hi = if max.1 { score < max.0 } else { score <= max.0 };
    lo && hi
}

/// ZINCRBY key increment member：成员分数加增量（新成员从 0 起），
/// 返回新分数。inf + -inf = NaN 拒绝（Redis 同款报错，不落盘）。
pub(crate) fn cmd_zincrby(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'zincrby'");
    }
    let key = &rest[0];
    if check_not_reserved(key).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let Ok(incr) = String::from_utf8_lossy(&rest[1]).parse::<f64>() else {
        return Reply::err("value is not a valid float");
    };
    if incr.is_nan() {
        return Reply::err("value is not a valid float");
    }
    // plan47 W3：混合路径 O(1)（member key 读改写；miss fallback chunk 扫描）
    let member = &rest[2];
    match io(h).zincrby_mixed(key, incr, member) {
        Some(Ok(new)) => Reply::Bulk(Some(new.to_string().into_bytes())),
        Some(Err(msg)) => Reply::err(&msg),
        None => Reply::err("zincrby failed: internal error"),
    }
}

/// ZRANK/ZREVRANK key member：排序后位置（0 起），并列分数按 member
/// 字典序决胜（zset_load 排序口径 = Redis）。不存在返 nil。
/// plan56 树分派补齐：member key O(1) 取分 → 树 rank_of（块前缀和 +
/// 块内二分 = O(log N)，W0 全量加载排序 ~2ms 级对 10 万元素键）；
/// 无 member key（旧数据）/树 peek miss → W0 全量路径不变。
pub(crate) fn cmd_zrank(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], rev: bool) -> Reply {
    if rest.len() != 2 {
        let name = if rev { "zrevrank" } else { "zrank" };
        return Reply::err(format!("wrong number of arguments for '{name}'"));
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // 树路径：member key 事实源取分（位精确——树建源同为 member key 合并读）。
    // 任一 miss（无 member key=旧数据 / 树未建 / rank_of 落空=并发窗口树
    // 瞬时陈旧）→ W0 全量裁决，不抢答 nil。
    if let Some(score) = io(h).zscore_mixed(key, &rest[1]) {
        if let Some(tree) = io(h).zset_tree_peek_view(key) {
            if let Some(i) = tree.rank_of(&(score, rest[1].clone())) {
                let rank = if rev { tree.total - 1 - i } else { i };
                return Reply::Integer(rank as i64);
            }
        }
    }
    // W0：无 member key（旧数据/整写早于 member key 时代）或树路径落空
    let items = io(h).zset_load_view(key);
    match items.iter().position(|(_, m)| m == &rest[1]) {
        None => Reply::Bulk(None),
        Some(i) => {
            let rank = if rev { items.len() - 1 - i } else { i };
            Reply::Integer(rank as i64)
        }
    }
}

/// ZRANGEBYSCORE key min max [WITHSCORES] [LIMIT offset count]
/// ZREVRANGEBYSCORE key max min [WITHSCORES] [LIMIT offset count]
/// rev 模式参数序反转（max 在前），结果降序。count < 0 = 从 offset 起全量。
pub(crate) fn cmd_zrangebyscore(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], rev: bool) -> Reply {
    let name = if rev { "zrevrangebyscore" } else { "zrangebyscore" };
    if rest.len() < 3 {
        return Reply::err(format!("wrong number of arguments for '{name}'"));
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // 正序参数序 min max；逆序版是 max min——解析后按 rev 换序
    let (Some(a), Some(b)) = (parse_score_bound(&rest[1]), parse_score_bound(&rest[2])) else {
        return Reply::err("min or max is not a float");
    };
    let (min, max) = if rev { (b, a) } else { (a, b) };
    let mut withscores = false;
    let mut offset = 0usize;
    let mut count: isize = -1;
    let mut i = 3;
    while i < rest.len() {
        let arg = String::from_utf8_lossy(&rest[i]).to_lowercase();
        match arg.as_str() {
            "withscores" => {
                withscores = true;
                i += 1;
            }
            "limit" => {
                if i + 2 >= rest.len() {
                    return Reply::err("syntax error");
                }
                let Ok(o) = String::from_utf8_lossy(&rest[i + 1]).parse::<isize>() else {
                    return Reply::err("value is not an integer or out of range");
                };
                let Ok(c) = String::from_utf8_lossy(&rest[i + 2]).parse::<isize>() else {
                    return Reply::err("value is not an integer or out of range");
                };
                if o < 0 {
                    return Reply::err("OFFSET is negative");
                }
                offset = o as usize;
                count = c;
                i += 3;
            }
            _ => return Reply::err("syntax error"),
        }
    }
    let mut matched: Vec<(f64, Vec<u8>)> = if let Some(hit) = io(h).zset_range_view(key, min, max) {
        // plan56 P0：树路径（二分区间 + LIMIT 在切片上 skip/take——树已
        // 有序，filter 消失；dirty 态也走树（增量维护，无合并读税））
        hit
    } else {
        io(h)
            .zset_load_view(key)
            .into_iter()
            .filter(|(s, _)| score_in_range(*s, min, max))
            .collect()
    };
    if rev {
        matched.reverse();
    }
    let page: Vec<(f64, Vec<u8>)> = if count < 0 {
        matched.into_iter().skip(offset).collect()
    } else {
        matched.into_iter().skip(offset).take(count as usize).collect()
    };
    let mut out = Vec::new();
    for (score, m) in page {
        out.push(Reply::Bulk(Some(m)));
        if withscores {
            out.push(Reply::Bulk(Some(score.to_string().into_bytes())));
        }
    }
    Reply::Array(out)
}

/// ZCOUNT key min max：分数区间内成员数（不开数组，只计数）
pub(crate) fn cmd_zcount(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'zcount'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let Some(min) = parse_score_bound(&rest[1]) else {
        return Reply::err("min or max is not a float");
    };
    let Some(max) = parse_score_bound(&rest[2]) else {
        return Reply::err("min or max is not a float");
    };
    let n = if let Some(hit) = io(h).zset_range_view(key, min, max) {
        // plan56 P0：树路径——区间切片 len 即计数（二分，无全量 filter）
        hit.len()
    } else {
        io(h)
            .zset_load_view(key)
            .iter()
            .filter(|(s, _)| score_in_range(*s, min, max))
            .count()
    };
    Reply::Integer(n as i64)
}

/// ZRANGEBYLEX/ZREVRANGEBYLEX key min max [LIMIT o c]：字典序区间
/// （BATCH-146 广度差分补命令面；语义锚 r8 实测：`-`=负无穷、`+`=正无穷、
/// `[x`=含、`(x`=不含；同分集合用，异分结果按字典序过滤——与 Redis 一致
/// ZRANGEBYLEX/ZREVRANGEBYLEX key min max [LIMIT o c]：字典序区间
/// （BATCH-146 广度差分补命令面；语义锚 r8 实测：`-`=负无穷、`+`=正无穷、
/// `[x`=含、`(x`=不含——成员按字节序比较，score 不参与过滤）。
pub(crate) fn cmd_zrangebylex(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], rev: bool) -> Reply {
    let name = if rev { "zrevrangebylex" } else { "zrangebylex" };
    if rest.len() < 3 {
        return Reply::err(format!("wrong number of arguments for '{name}'"));
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    // 正序 min max；逆序版 max min——解析后按 rev 换序
    let (min_b, max_b) = if rev { (&rest[2], &rest[1]) } else { (&rest[1], &rest[2]) };
    // (值, 含否, 是无穷端点)
    let parse = |b: &[u8]| -> Result<(Option<Vec<u8>>, bool), Reply> {
        if b == b"-" || b == b"+" {
            return Ok((None, true)); // 无穷：min 的 - / max 的 + 都不设界
        }
        match b.first() {
            Some(b'[') => Ok((Some(b[1..].to_vec()), true)),
            Some(b'(') => Ok((Some(b[1..].to_vec()), false)),
            _ => Err(Reply::err("min or max not valid string range item")),
        }
    };
    let (min_v, min_inc) = match parse(min_b) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let (max_v, max_inc) = match parse(max_b) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut out: Vec<Vec<u8>> = io(h)
        .zset_load(key)
        .into_iter()
        .filter(|(_, m)| {
            let ge = match &min_v {
                None => true,
                Some(lo) => {
                    if min_inc {
                        m.as_slice() >= lo.as_slice()
                    } else {
                        m.as_slice() > lo.as_slice()
                    }
                }
            };
            let le = match &max_v {
                None => true,
                Some(hi) => {
                    if max_inc {
                        m.as_slice() <= hi.as_slice()
                    } else {
                        m.as_slice() < hi.as_slice()
                    }
                }
            };
            ge && le
        })
        .map(|(_, m)| m)
        .collect();
    if rev {
        out.reverse();
    }
    // LIMIT offset count（可选）
    let mut items = out;
    if let (Some(o), Some(c)) = (rest.get(3), rest.get(4)) {
        if String::from_utf8_lossy(o).eq_ignore_ascii_case("limit") {
            let Ok(off) = String::from_utf8_lossy(c).parse::<usize>() else {
                return Reply::err("value is not an integer or out of range");
            };
            let cnt: usize = match rest.get(5) {
                Some(v) => match String::from_utf8_lossy(v).parse::<i64>() {
                    Ok(n) if n < 0 => items.len(),
                    Ok(n) => n as usize,
                    Err(_) => return Reply::err("value is not an integer or out of range"),
                },
                None => return Reply::err("syntax error"),
            };
            items = items.into_iter().skip(off).take(cnt).collect();
        }
    }
    Reply::Array(items.into_iter().map(|v| Reply::Bulk(Some(v))).collect())
}
