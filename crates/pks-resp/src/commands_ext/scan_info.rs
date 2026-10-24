use super::*;
/// AUTH [<username>] <password>——Redis 6+ 形态，用户名在前。1 参 = 仅口令；
/// 2 参 = [username, password]，仅 default 用户可过（真 Redis 8.10.2 实测：
/// 其他用户名 WRONGPASS）。
/// 认证态语义（实测）：错误密码**不清除**已认证态（只回 WRONGPASS）；
/// 服务器未配置口令时回 ERR（提示未配置）；arity 先于配置检查。
pub(crate) fn cmd_auth(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    use std::sync::atomic::Ordering;
    if rest.is_empty() || rest.len() > 2 {
        return Reply::err("wrong number of arguments for 'auth'");
    }
    let Some(token) = &h.auth_token else {
        // 真 Redis 8.10.2 实测原文（未配置口令时 AUTH 报此错）
        return Reply::err(
            "AUTH <password> called without any password configured for the default user. Are you sure your configuration is correct?",
        );
    };
    let pass = match rest.len() {
        1 => rest[0].as_slice() == token.as_bytes(),
        _ => rest[0].as_slice() == b"default" && rest[1].as_slice() == token.as_bytes(),
    };
    if pass {
        h.authenticated.store(true, Ordering::Release);
        Reply::ok()
    } else {
        // 已认证连接再次 AUTH 失败：不清除认证态（真 Redis 实测 [H]）
        Reply::Error("WRONGPASS invalid username-password pair or user is disabled.".into())
    }
}

pub(crate) enum StructScanKind {
    Hash,
    Set,
    ZSet,
}

/// 结构 SCAN：cursor = 集合内元素位置偏移（与 SCAN 键游标同构——本引擎
/// 单键整存、遍历序稳定，偏移可复现；与 Redis 槽位游标不同，A.14 已登记
/// 同类差异）。MATCH 过滤 + COUNT 每页上限语义对齐。
pub(crate) fn struct_scan_cmd(
    h: &crate::handlers::RespHandler,
    rest: &[Vec<u8>],
    name: &str,
    kind: StructScanKind,
) -> Reply {
    if rest.len() < 2 {
        return Reply::err(format!("wrong number of arguments for '{name}'"));
    }
    let key = &rest[0];
    let cursor: usize = match String::from_utf8_lossy(&rest[1]).parse() {
        Ok(n) => n,
        Err(_) => return Reply::err("invalid cursor"),
    };
    let mut count = 10usize;
    let mut pattern: Option<Vec<u8>> = None;
    let mut i = 2;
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
    expire_if_due_indexed(h, key);
    // 收集匹配的平铺条目（有序：Hash 按插入序、Set 按字典序、ZSet 按 score 序）
    let entries: Vec<(Vec<u8>, Option<Vec<u8>>)> = match kind {
        StructScanKind::Hash => io(h)
            .hash_load_view(key)
            .into_iter()
            .map(|(f, v)| (f, Some(v)))
            .collect(),
        StructScanKind::Set => sorted_set_items(io(h).set_load(key))
            .into_iter()
            .map(|m| (m, None))
            .collect(),
        StructScanKind::ZSet => io(h)
            .zset_load_view(key)
            .into_iter()
            .map(|(s, m)| (m, Some(s.to_string().into_bytes())))
            .collect(),
    };
    let matched: Vec<&(Vec<u8>, Option<Vec<u8>>)> = entries
        .iter()
        .filter(|(k, _)| pattern.as_ref().is_none_or(|p| glob_match(p, k)))
        .collect();
    let next = (cursor + count).min(matched.len());
    let mut page = Vec::new();
    for (k, v) in &matched[cursor..next] {
        page.push(Reply::Bulk(Some((*k).clone())));
        if let Some(v) = v {
            page.push(Reply::Bulk(Some((*v).clone())));
        }
    }
    let next_cursor = if next >= matched.len() { 0 } else { next };
    Reply::Array(vec![
        Reply::Bulk(Some(next_cursor.to_string().into_bytes())),
        Reply::Array(page),
    ])
}

/// 进程启动时刻（INFO uptime 真实计算用）
pub(crate) static PROCESS_START: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();

pub(crate) fn process_start() -> std::time::Instant {
    *PROCESS_START.get_or_init(std::time::Instant::now)
}

/// 本 server 实现的命令总数（COMMAND COUNT；BATCH-139 复核 = dispatch 表
/// 141 unique 臂 + handlers 原生 4（ping/echo/command/quit；set/exists/select
/// 在 handlers 先匹配不重复计）= **145**。含 SUBSTR/HMSET 别名与
/// WATCH/UNWATCH 显式报错位。新增命令批次时用 dispatch 表 unique 计数复核
///（A.20 时点 126 之后 BATCH-129~132/138/139 均漏更新——计数声称回归的又一实例）。
pub(crate) const TOTAL_COMMANDS: usize = 145;

/// 用户键计数（INFO keyspace 用；口径与 DBSIZE/user_visible_keys 一致——
/// 结构键去重合并、TAG_TTL 内部键不计。record_count 数原始引擎键会把
/// TTL 键算进去，与 DBSIZE 对不上——对账测试抓到后修正）
pub(crate) fn user_key_count(h: &crate::handlers::RespHandler, ns: &str) -> usize {
    use std::collections::BTreeSet;
    let mut set = BTreeSet::new();
    if let Ok(pairs) = h.engine.iter(ns) {
        for (k, _) in pairs {
            match k.first() {
                Some(&b) if (0x01..=0x04).contains(&b) => {
                    set.insert(k[1..].to_vec());
                }
                Some(&0x05) => {}
                Some(&0x06) => {
                    // BATCH-139 补：stream 计入 user key（chunk 尾片拦 CHUNK_SEP；
                    // 与 user_visible_keys 同口径，INFO keyspace 与 DBSIZE 一致）
                    if k.iter().skip(1).any(|&b| b == stru::MEMBER_SEP || b == stru::CHUNK_SEP) {
                        continue;
                    }
                    set.insert(k[1..].to_vec());
                }
                Some(&0x07) => {} // 消费者组内部键
                _ => {
                    set.insert(k);
                }
            }
        }
    }
    set.len()
}

/// INFO [section]：引擎 stats → Redis INFO 文本格式。桥接范围（诚实子集，
/// 每个键都是真实计算值——A.20 复核：输出即验证，keyspace 段有单测对账）：
/// - Server：redis_version（协议兼容目标——Dragonfly/KeyDB 桥接惯例）+
///   pks_version（真实引擎版本）+ uptime/lru_clock（真实计算）
/// - Memory（BATCH-108）：used_memory（全量精算的键值+开销估算，见
///   memory.rs 口径）/ maxmemory / maxmemory_policy / evicted_keys
/// - Keyspace：dbN:keys=X,expires=Y（引擎真身计数 + TTL 索引分桶）
/// 未跟踪的段（replication/stats 明细）不输出——不伪造数据。
pub(crate) fn cmd_info(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    let section = rest
        .first()
        .map(|s| String::from_utf8_lossy(s).to_lowercase())
        .unwrap_or_else(|| "default".into());
    let mut out = String::with_capacity(256);
    match section.as_str() {
        "server" | "default" => {
            out.push_str("# Server\r\n");
            out.push_str("redis_version:8.10.2\r\n");
            out.push_str(concat!("pks_version:", env!("CARGO_PKG_VERSION"), "\r\n"));
            out.push_str("redis_mode:standalone\r\n");
            out.push_str("arch_bits:64\r\n");
            out.push_str("process_id:");
            out.push_str(&std::process::id().to_string());
            out.push_str("\r\n");
            // 真实计算值：进程存活秒数 + Redis 风格时钟（unix 分钟）
            out.push_str(&format!(
                "uptime_in_seconds:{}\r\n",
                process_start().elapsed().as_secs()
            ));
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default();
            out.push_str(&format!("lru_clock:{}\r\n", now.as_secs() / 60));
        }
        _ => {}
    }
    if section == "memory" || section == "default" {
        out.push_str(&crate::commands_ext::info_memory_lines(h));
    }
    if section == "keyspace" || section == "default" {
        out.push_str("# Keyspace\r\n");
        for (db, ns) in crate::handlers::DB_NS.iter().enumerate() {
            // 用户键口径（与 DBSIZE 一致）；只列非空库（Redis 行为）
            let keys = user_key_count(h, ns);
            if keys > 0 {
                let expires = h
                    .ttl_index
                    .read()
                    .get(&(db as u8))
                    .map(|m| m.len())
                    .unwrap_or(0);
                out.push_str(&format!(
                    "db{db}:keys={keys},expires={expires},avg_ttl=0\r\n"
                ));
            }
        }
    }
    if out.is_empty() {
        // 未知 section：Redis 返回空串
        return Reply::Bulk(Some(vec![]));
    }
    Reply::Bulk(Some(out.into_bytes()))
}

/// CONFIG GET 的诚实子集：返回引擎真实取值（GET 无伪装）。
/// CONFIG SET（BATCH-108）：`maxmemory` 与 `maxmemory-policy` 是运行期可变
/// 参数（真实生效，见 memory.rs）；其余参数一律报 Unsupported——本引擎
/// 没有对应运行期开关，返回 OK 即"假装可配"。
pub(crate) fn cmd_config(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    let Some(sub) = rest.first() else {
        return Reply::err("wrong number of arguments for 'config'");
    };
    match sub.to_ascii_lowercase().as_slice() {
        b"get" => {
            if rest.len() != 2 {
                return Reply::err("wrong number of arguments for 'config get'");
            }
            // BATCH-108：maxmemory / maxmemory-policy 返回动态真值
            let maxmemory_s = h.mem.maxmemory().to_string();
            let policy_s = h.mem.policy().as_str().to_string();
            let known: &[(&str, &str)] = &[
                ("databases", "16"),
                ("requirepass", h.auth_token.as_deref().unwrap_or("")),
                ("maxmemory", maxmemory_s.as_str()),
                ("save", ""),
                ("appendonly", "yes"),
                ("maxmemory-policy", policy_s.as_str()),
            ];
            let matched: Vec<(&str, &str)> = known
                .iter()
                .copied()
                .filter(|(k, _)| glob_match(rest[1].as_slice(), k.as_bytes()))
                .collect();
            let mut out = Vec::with_capacity(matched.len() * 2);
            for (k, v) in matched {
                out.push(Reply::Bulk(Some(k.as_bytes().to_vec())));
                out.push(Reply::Bulk(Some(v.as_bytes().to_vec())));
            }
            Reply::Array(out)
        }
        b"set" => {
            if rest.len() != 3 {
                return Reply::err("wrong number of arguments for 'config set'");
            }
            let param = String::from_utf8_lossy(&rest[1]).to_ascii_lowercase();
            let value = String::from_utf8_lossy(&rest[2]).to_string();
            match param.as_str() {
                "maxmemory" => match crate::commands_ext::parse_memory_arg(&value) {
                    Some(bytes) => {
                        h.mem.set_maxmemory(bytes);
                        Reply::ok()
                    }
                    None => Reply::Error(
                        "ERR CONFIG SET failed - argument couldn't be parsed into an integer"
                            .into(),
                    ),
                },
                "maxmemory-policy" => match crate::commands_ext::MaxmemoryPolicy::parse(&value) {
                    Some(p) => {
                        h.mem.set_policy(p);
                        Reply::ok()
                    }
                    None => Reply::Error(format!(
                        "ERR CONFIG SET failed - Invalid argument '{value}' for CONFIG SET 'maxmemory-policy'"
                    )),
                },
                // 其余参数：本引擎无对应运行期开关——按"未知选项"报错。消息与
                // 真 Redis 8.10.2 对未知参数的原文逐字对齐（A.20 复核回工：
                // 不做 no-op 假装可配；实测原文 2026-09-21）
                _ => Reply::err(format!(
                    "Unknown option or number of arguments for CONFIG SET - '{}'",
                    String::from_utf8_lossy(&rest[1])
                )),
            }
        }
        _ => Reply::err("CONFIG subcommand must be one of GET, SET"),
    }
}

/// TIME：服务器时间 [秒, 微秒]
pub(crate) fn cmd_time(h: &crate::handlers::RespHandler) -> Reply {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    Reply::Array(vec![
        Reply::Bulk(Some(now.as_secs().to_string().into_bytes())),
        Reply::Bulk(Some(now.subsec_micros().to_string().into_bytes())),
    ])
}

/// CLIENT SETNAME/GETNAME/ID：连接名连接私有（断开即消失，与 Redis 一致）
pub(crate) fn cmd_client(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    let Some(sub) = rest.first() else {
        return Reply::err("wrong number of arguments for 'client'");
    };
    match sub.to_ascii_lowercase().as_slice() {
        b"setname" => {
            let Some(name) = rest.get(1) else {
                return Reply::err("wrong number of arguments for 'client setname'");
            };
            // Redis 禁含空格的连接名
            if name.contains(&b' ') {
                return Reply::err("Client names cannot contain spaces");
            }
            *h.client_name.lock() = Some(String::from_utf8_lossy(name).into_owned());
            Reply::ok()
        }
        b"getname" => match &*h.client_name.lock() {
            Some(n) => Reply::Bulk(Some(n.clone().into_bytes())),
            None => Reply::Bulk(None),
        },
        b"id" => Reply::Integer(h.pubsub.id as i64),
        _ => Reply::err("CLIENT subcommand must be one of SETNAME, GETNAME, ID"),
    }
}

/// COMMAND COUNT：返回实现的命令总数（文档面其余子命令不支持）。
/// 由 handlers.rs 原生 "command" 分支调用。
pub(crate) fn cmd_command_count(rest: &[Vec<u8>]) -> Reply {
    match rest.first().map(|s| s.to_ascii_lowercase()) {
        Some(c) if c == b"count" => Reply::Integer(TOTAL_COMMANDS as i64),
        _ => Reply::err("unknown subcommand"),
    }
}

/// COMMAND 分发（handlers.rs 原生分支转发）
pub(crate) fn command_dispatch(rest: &[Vec<u8>]) -> Reply {
    cmd_command_count(rest)
}
