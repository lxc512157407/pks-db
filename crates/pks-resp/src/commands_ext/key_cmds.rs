use super::*;
pub(crate) fn cmd_type(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'type'");
    }
    let key = &rest[0];
    if h.engine.get(h.db_ns(), key).map(|v| v.is_some()).unwrap_or(false) {
        return Reply::Simple("string".into());
    }
    if io(h).exists(stru::TAG_HASH, key) {
        return Reply::Simple("hash".into());
    }
    if io(h).exists(stru::TAG_LIST, key) {
        return Reply::Simple("list".into());
    }
    if io(h).exists(stru::TAG_SET, key) {
        return Reply::Simple("set".into());
    }
    if io(h).exists(stru::TAG_ZSET, key) {
        return Reply::Simple("zset".into());
    }
    if io(h).exists(stru::TAG_STREAM, key) {
        return Reply::Simple("stream".into());
    }
    Reply::Simple("none".into())
}

pub(crate) fn cmd_flushdb(h: &crate::handlers::RespHandler) -> Reply {
    // 遍历删除当前库全部 key（含内部结构键与 TTL 键）
    match h.engine.iter(h.db_ns()) {
        Ok(pairs) => {
            for (k, _) in pairs {
                let _ = h.engine.remove(h.db_ns(), &k);
            }
        }
        Err(_) => {}
    }
    // TTL 索引只清当前库桶（A.19 多库后其他库的条目必须保留——原版
    // 整表 clear 是单库时代遗留，会把别的库 TTL 项连带清掉）
    let db = h.db.load(std::sync::atomic::Ordering::Acquire);
    h.ttl_index.write().remove(&db);
    // BATCH-126：访问统计只清当前库桶（与 TTL 索引同款多库纪律）。
    h.mem.access_clear_db(db);
    if h.ttl_index.read().is_empty() {
        h.ttl_any.store(false, std::sync::atomic::Ordering::Release);
    }
    Reply::ok()
}

/// TTL 感知 GET：过期则删除
pub(crate) fn cmd_get_ttl_aware(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'get'");
    }
    let key = &rest[0];
    // 惰性过期检查
    if expire_if_due_indexed(h, key) {
        return Reply::Bulk(None);
    }
    match h.engine.get(h.db_ns(), key) {
        Ok(Some(v)) => Reply::Bulk(Some(v)),
        _ => Reply::Bulk(None),
    }
}

/// TTL 感知 DEL：过期则删除
pub(crate) fn cmd_del_ttl_aware(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'del'");
    }
    let mut deleted: i64 = 0;
    for key in rest {
        // 惰性过期：先检查是否过期（会触发删除）
        expire_if_due_indexed(h, key);
        // 级联：结构键 + TTL 键 + 索引项（DEL 语义 = key 整体消失）。
        // 计数口径（收敛批修复）：Redis 回"被删的用户 key 数"（每 key 恒
        // ≤1）——原实现对每个命中的 TAG 键各 +1，建组流键（主键+TAG_STREAM
        // +TAG_SGROUP 三键）DEL 回 3、双形态回 2（XCLAIM 对拍场景实锤）。
        // 改为按 key 计：任一形态删成功即 +1。
        let io = io(h);
        let mut removed_any = h.engine.remove(h.db_ns(), key).unwrap_or(false);
        for tag in [stru::TAG_HASH, stru::TAG_LIST, stru::TAG_SET, stru::TAG_ZSET, stru::TAG_TTL, stru::TAG_STREAM, stru::TAG_SGROUP] {
            if io.exists(tag, key) {
                let _ = io.store(tag, key, None);
                removed_any = true;
            }
        }
        if removed_any {
            deleted += 1;
        }
        let db = h.db.load(std::sync::atomic::Ordering::Acquire);
        // 只删本 db 桶中该 key 的 TTL 项（不动其他 key 的条目）
        if let Some(m) = h.ttl_index.write().get_mut(&db) {
            m.remove(key);
        }
        // DEL 后可能清空索引——回写 ttl_any
        if h.ttl_index.read().is_empty() {
            h.ttl_any.store(false, std::sync::atomic::Ordering::Release);
        }
    }
    Reply::Integer(deleted)
}

/// Redis glob 风格模式匹配（KEYS/SCAN MATCH 共用）：
/// `*` 任意序列、`?` 单字符、`[abc]`/`[^abc]` 字符类、`\` 转义。
/// 手写而非引 regex crate——语法面就这四种，~40 行换零新依赖。
pub(crate) fn glob_match(pattern: &[u8], s: &[u8]) -> bool {
    fn match_at(p: &[u8], s: &[u8]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some(b'*') => {
                // 贪心回退：'*' 匹配 0..=len 任意长度
                (0..=s.len()).rev().any(|i| match_at(&p[1..], &s[i..]))
            }
            Some(b'?') => !s.is_empty() && match_at(&p[1..], &s[1..]),
            Some(b'[') => {
                let (neg, rest) = match p.get(1) {
                    Some(b'^') => (true, &p[2..]),
                    _ => (false, &p[1..]),
                };
                let mut i = 0usize;
                let mut hit = false;
                while i < rest.len() && rest[i] != b']' {
                    if i + 2 < rest.len() && rest[i + 1] == b'-' {
                        let lo = rest[i];
                        let hi = rest[i + 2];
                        if let Some(&c) = s.first() {
                            hit = hit || (lo..=hi).contains(&c);
                        }
                        i += 3;
                    } else {
                        if Some(&rest[i]) == s.first() {
                            hit = true;
                        }
                        i += 1;
                    }
                }
                if i >= rest.len() {
                    // 未闭合的 '[' 按字面量处理
                    return Some(&b'[') == s.first() && match_at(&p[1..], &s[1..]);
                }
                hit != neg && !s.is_empty() && match_at(&rest[i + 1..], &s[1..])
            }
            Some(b'\\') => {
                let next = p.get(1).unwrap_or(&b'\\');
                Some(next) == s.first() && match_at(&p[2..], &s[1..])
            }
            Some(&c) => Some(&c) == s.first() && match_at(&p[1..], &s[1..]),
        }
    }
    match_at(pattern, s)
}

/// 用户可见键集合（plan43 A.14 收口）：iter RESP_NS 取所有键，
/// - TAG_HASH(0x01)/TAG_LIST(0x02)/TAG_SET(0x03)/TAG_ZSET(0x04) 切首字节取 user_key
/// - TAG_TTL(0x05) 跳过（TTL 键非 user 可见键，user key 存在性看是否有非 TTL 结构键）
/// - 其他原样
/// P3 拆分后此函数需重写（结构键不再平铺 RESP_NS）。  
pub(crate) fn user_visible_keys(h: &crate::handlers::RespHandler) -> Vec<Vec<u8>> {
    use std::collections::BTreeSet;
    let mut set = BTreeSet::new();
    if let Ok(pairs) = h.engine.iter(h.db_ns()) {
        for (k, _) in pairs {
            match k.first() {
                Some(&b) if (0x01..=0x04).contains(&b) => {
                    // plan47 W3：混合存储的 member key（`<TAG><key><0x1e>…`）、
                    // 计数器键（`<TAG><key><0x1e>#`）与 chunk 尾片键
                    // （`<TAG><key><0x1f>00000001`）首字节同为 TAG，但尾部
                    // 带分隔字节——不是 user 可见键，折叠成 `<key>` 会把
                    // user key 重复 N 次污染集合（回归测试实锤：100 field
                    // 的 hash 让 bigh 出现 4 次）。0x1e/0x1f 都拦。
                    if k.iter().skip(1).any(|&b| b == stru::MEMBER_SEP || b == stru::CHUNK_SEP) {
                        continue;
                    }
                    set.insert(k[1..].to_vec());
                }
                Some(&0x05) => {} // TTL 内部键，不计入 user 可见键集合
                Some(&0x06) => {
                    // BATCH-139 补：stream 结构键折叠成 user key（BATCH-138
                    // 遗漏——stream 键在 KEYS 里不可见）。chunk 尾片拦 CHUNK_SEP
                    if k.iter().skip(1).any(|&b| b == stru::MEMBER_SEP || b == stru::CHUNK_SEP) {
                        continue;
                    }
                    set.insert(k[1..].to_vec());
                }
                Some(&0x07) => {} // BATCH-139：消费者组元数据内部键，不可见
                _ => {
                    // string 主键 / 普通 key
                    set.insert(k);
                }
            }
        }
    }
    set.into_iter().collect()
}

/// KEYS pattern（过滤内部键）。P1 遗留修复：原先分发表丢弃 pattern 参数，
/// `KEYS user:*` 返回全量——静默错误行为。
pub(crate) fn cmd_keys_filtered(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'keys'");
    }
    let pattern = &rest[0];
    let keys = user_visible_keys(h);
    let matched: Vec<_> = keys
        .into_iter()
        .filter(|k| glob_match(pattern, k))
        .map(|k| Reply::Bulk(Some(k)))
        .collect();
    Reply::Array(matched)
}

/// SCAN cursor [MATCH pattern] [COUNT count]（过滤内部键）。
/// P1 遗留修复（2026-09-21）：
/// - MATCH 原先显式忽略（`"match" => i += 2`）——带模式扫描拿到全量结果
/// - 游标恒返 0 + take(count)——超 COUNT 的键永远扫不到，迭代不完整。
///   现按 user 可见键排序后的有序键列表做偏移游标：cursor = 下一段起始下标，
///   末段返 0；底层有序，偏移可复现。游标语义 = 按匹配集的位置游标（与 Redis
///   哈希槽反向二进制迭代不同——A.14 已记录差异，归 SKIP_NOT_COMP）。
pub(crate) fn cmd_scan_filtered(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'scan'");
    }
    let cursor: usize = match String::from_utf8_lossy(&rest[0]).parse() {
        Ok(n) => n,
        Err(_) => return Reply::err("invalid cursor"),
    };
    let mut count = 10usize;
    let mut pattern: Option<Vec<u8>> = None;
    let mut i = 1;
    while i < rest.len() {
        let arg = String::from_utf8_lossy(&rest[i]).to_lowercase();
        match arg.as_str() {
            "count" => {
                let Some(v) = rest.get(i + 1) else {
                    return Reply::err("syntax error");
                };
                match String::from_utf8_lossy(v).parse::<usize>() {
                    Ok(0) => count = 10,
                    Ok(n) => count = n.min(1000),
                    Err(_) => return Reply::err("value is not an integer or out of range"),
                }
                i += 2;
            }
            "match" => {
                let Some(v) = rest.get(i + 1) else {
                    return Reply::err("syntax error");
                };
                pattern = Some(v.clone());
                i += 2;
            }
            _ => return Reply::err("syntax error"),
        }
    }
    let mut matched: Vec<Vec<u8>> = user_visible_keys(h)
        .into_iter()
        .filter(|k| pattern.as_ref().is_none_or(|p| glob_match(p, k)))
        .collect();
    matched.sort();
    let next = (cursor + count).min(matched.len());
    let page: Vec<_> = matched
        .iter()
        .skip(cursor)
        .take(count)
        .map(|k| Reply::Bulk(Some(k.clone())))
        .collect();
    let next_cursor = if next >= matched.len() { 0 } else { next };
    Reply::Array(vec![
        Reply::Bulk(Some(next_cursor.to_string().into_bytes())),
        Reply::Array(page),
    ])
}

/// DBSIZE 覆盖（plan43 A.14）：原实现只数 RESP_NS 主键，结构键漏。
pub(crate) fn cmd_dbsize_filtered(h: &crate::handlers::RespHandler) -> Reply {
    Reply::Integer(user_visible_keys(h).len() as i64)
}
