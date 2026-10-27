use super::*;
/// ZPOPMIN/ZPOPMAX key [count]：弹出最小/最大分数成员（排序口径
/// (score, member)）。返回 [member, score, ...] 平铺；count≥1 时 ZPOPMAX
/// 按 Redis 语义**降序**返回（原实现对 count≥2 返回升序——修复）。
/// plan56 树分派补齐：树 peek → rank_slice 头/尾页圈受害集 → 批量点删
/// （member key 批删 + 注册表单趟 + 树一次批量维护），无树/前置不过 →
/// W0 整写路径（zset_store 收敛点自愈 member key/计数/树/pax）。
pub(crate) fn cmd_zpopminmax(h: &crate::handlers::RespHandler, rest: &[Vec<u8>], min: bool) -> Reply {
    if rest.is_empty() || rest.len() > 2 {
        return Reply::err("wrong number of arguments for 'zpopmin/zpopmax'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let parse_count = |len: usize| -> Result<usize, ()> {
        match rest.get(1) {
            None => Ok(1),
            Some(c) => match String::from_utf8_lossy(c).parse::<usize>() {
                Ok(n) if n > 0 => Ok(n.min(len)),
                _ => Err(()),
            },
        }
    };
    // 树路径
    if let Some(tree) = io(h).zset_tree_peek_view(key) {
        if tree.total > 0 {
            if let Ok(count) = parse_count(tree.total) {
                let victims = if min {
                    tree.rank_slice(0, count)
                } else {
                    let mut v = tree.rank_slice(tree.total - count, tree.total);
                    v.reverse(); // ZPOPMAX 多元素降序（Redis 语义）
                    v
                };
                let total = tree.total;
                // 归还快照独占（写侧树维护 get_mut 快路径；持有 Arc 调写
                // = 恒深拷贝 O(N)）
                drop(tree);
                if !victims.is_empty()
                    && io(h)
                        .zrem_victims_tree(key, &victims, total)
                        .is_some()
                {
                    let mut out = Vec::with_capacity(victims.len() * 2);
                    for (score, m) in victims {
                        out.push(Reply::Bulk(Some(m)));
                        out.push(Reply::Bulk(Some(score.to_string().into_bytes())));
                    }
                    return Reply::Array(out);
                }
            } else {
                return Reply::err("value is not an integer or out of range");
            }
        }
    }
    // W0：无树/树路径前置不过（旧数据键、计数漂移迁移态）
    let mut items = io(h).zset_load(key);
    if items.is_empty() {
        return Reply::Array(vec![]);
    }
    let Ok(count) = parse_count(items.len()) else {
        return Reply::err("value is not an integer or out of range");
    };
    let popped: Vec<(f64, Vec<u8>)> = if min {
        items.drain(..count).collect()
    } else {
        let mut v = items.drain(items.len() - count..).collect::<Vec<_>>();
        v.reverse(); // 降序（修复：原实现升序）
        v
    };
    let _ = io(h).zset_store(key, &items);
    let mut out = Vec::with_capacity(popped.len() * 2);
    for (score, m) in popped {
        out.push(Reply::Bulk(Some(m)));
        out.push(Reply::Bulk(Some(score.to_string().into_bytes())));
    }
    Reply::Array(out)
}

/// ZMSCORE key member [member ...]：批量取分数（缺失 → nil）。
/// plan56 树分派补齐：member key 批量点读 O(M)（全命中免 O(N log N) 枚举
/// ——W0 对 10 万元素键是全量加载排序）；任一 miss（旧数据/不存在）才拉
/// 一次枚举视图裁决，miss 判 nil。
pub(crate) fn cmd_zmscore(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'zmscore'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let mut hits: Vec<Option<f64>> = rest[1..]
        .iter()
        .map(|m| io(h).zscore_mixed(key, m))
        .collect();
    if hits.iter().any(|h| h.is_none()) {
        // 旧数据兜底：member key miss ≠ 不存在（无 member key 时代数据
        // 只在注册表）——枚举一次，对 miss 槽位裁决
        let items = io(h).zset_load_view(key);
        for (i, m) in rest[1..].iter().enumerate() {
            if hits[i].is_none() {
                hits[i] = items.iter().find(|(_, mm)| mm == m).map(|(s, _)| *s);
            }
        }
    }
    Reply::Array(
        hits.into_iter()
            .map(|s| match s {
                Some(v) => Reply::Bulk(Some(v.to_string().into_bytes())),
                None => Reply::Bulk(None),
            })
            .collect(),
    )
}

/// ZREMRANGEBYRANK key start stop：按下标区间删（排序后下标，支持负数）。
/// plan56 树分派补齐：树 peek → rank_slice 圈受害集 → 批量点删（W0 全量
/// 加载+整写 ~O(N log N) → O(K log N)）；负下标归一走 normalize_rank_range
/// （修复 len 越界负值 as usize 回绕 panic）。
pub(crate) fn cmd_zremrangebyrank(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'zremrangebyrank'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let Ok(start) = String::from_utf8_lossy(&rest[1]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    let Ok(stop) = String::from_utf8_lossy(&rest[2]).parse::<isize>() else {
        return Reply::err("value is not an integer or out of range");
    };
    // 树路径
    if let Some(tree) = io(h).zset_tree_peek_view(key) {
        let (s, e) = stru::normalize_rank_range(start, stop, tree.total);
        if s >= e {
            return Reply::Integer(0);
        }
        let victims = tree.rank_slice(s, e);
        let total = tree.total;
        // 归还快照独占（写侧 get_mut 快路径，同 zpopminmax）
        drop(tree);
        if let Some(removed) = io(h).zrem_victims_tree(key, &victims, total) {
            return Reply::Integer(removed);
        }
    }
    // W0：无树/树路径前置不过（旧数据键、计数漂移迁移态）
    let mut items = io(h).zset_load(key);
    let (s, e) = stru::normalize_rank_range(start, stop, items.len());
    if s >= e {
        return Reply::Integer(0);
    }
    let removed = e - s;
    items.drain(s..e);
    match io(h).zset_store(key, &items) {
        Ok(()) => Reply::Integer(removed as i64),
        Err(e) if e.contains("WRONGTYPE") => Reply::raw_err(e),
        Err(e) => Reply::err(format!("zremrangebyrank failed: {e}")),
    }
}

/// ZREMRANGEBYSCORE key min max：按分数区间删（支持 ( 开闭区间语法）。
/// plan56 树分派补齐：受害集 = zset_range_view 三态分派（树二分 / pax 剪
/// 枝扫 / 全量 filter）→ 命中即批量点删（免 W0 整写；pax 表由 zrem 批删
/// 触发的树维护与塌缩面处理——pax 非事实源，陈旧无害）。
pub(crate) fn cmd_zremrangebyscore(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 {
        return Reply::err("wrong number of arguments for 'zremrangebyscore'");
    }
    let key = &rest[0];
    expire_if_due_indexed(h, key);
    let Some(min) = parse_score_bound(&rest[1]) else {
        return Reply::err("min or max is not a float");
    };
    let Some(max) = parse_score_bound(&rest[2]) else {
        return Reply::err("min or max is not a float");
    };
    // 树路径：受害集圈定后批量点删。zrem_victims_tree 前置校验失败
    // （计数漂移）→ 落 W0；pax 来源的命中集同理（非事实源，前置把关）。
    if let Some(victims) = io(h).zset_range_view(key, min, max) {
        if !victims.is_empty() {
            let total = io(h).zcard_mixed(key) as usize;
            if let Some(removed) = io(h).zrem_victims_tree(key, &victims, total) {
                return Reply::Integer(removed);
            }
        }
    }
    // W0：无树/区间空/树路径前置不过
    let mut items = io(h).zset_load(key);
    let before = items.len();
    items.retain(|(s, _)| !score_in_range(*s, min, max));
    let removed = before - items.len();
    if removed > 0 {
        match io(h).zset_store(key, &items) {
            Ok(()) => {}
            Err(e) => return Reply::err(format!("zremrangebyscore failed: {e}")),
        }
    }
    Reply::Integer(removed as i64)
}

/// ZSCAN key cursor [MATCH pattern] [COUNT count]：member/score 平铺
pub(crate) fn cmd_zscan(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    struct_scan_cmd(h, rest, "zscan", StructScanKind::ZSet)
}
