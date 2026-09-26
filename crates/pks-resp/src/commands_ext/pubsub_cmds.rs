use super::*;
/// PSUBSCRIBE pattern [pattern ...]
pub(crate) fn cmd_psubscribe(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'psubscribe'");
    }
    let mut out = Vec::with_capacity(rest.len());
    {
        let mut subs = h.pubsub.subs.lock();
        for pattern in rest {
            // 重复 PSUBSCRIBE 同 pattern：manager 只注册一份，本地照记（同上）
            let already = subs.iter().any(|t| t.pattern && t.name == *pattern);
            if !already {
                let token = SubToken {
                    name: pattern.clone(),
                    pattern: true,
                    conn_id: h.pubsub.id,
                    sender: h.pubsub.sender.clone(),
                };
                let _n = h.pubsub_manager.psubscribe(pattern.clone(), token.clone());
                subs.push(token);
            }
            out.push(Reply::Array(vec![
                Reply::Bulk(Some(b"psubscribe".to_vec())),
                Reply::Bulk(Some(pattern.clone())),
                Reply::Integer(subs.len() as i64),
            ]));
        }
    }
    finish_sub_replies(out)
}

/// PUNSUBSCRIBE [pattern ...]：无参 = 退订全部 pattern 订阅。
pub(crate) fn cmd_punsubscribe(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    let targets: Vec<Vec<u8>> = if rest.is_empty() {
        h.pubsub
            .subs
            .lock()
            .iter()
            .filter(|t| t.pattern)
            .map(|t| t.name.clone())
            .collect()
    } else {
        rest.to_vec()
    };
    let mut out = Vec::with_capacity(targets.len());
    {
        let mut subs = h.pubsub.subs.lock();
        for pattern in &targets {
            let remaining = h.pubsub_manager.punsubscribe(pattern, h.pubsub.id);
            subs.retain(|t| !t.pattern || t.name != *pattern);
            out.push(Reply::Array(vec![
                Reply::Bulk(Some(b"punsubscribe".to_vec())),
                Reply::Bulk(Some(pattern.clone())),
                Reply::Integer(remaining as i64),
            ]));
        }
    }
    finish_sub_replies(out)
}

/// PUBLISH channel message：fire-and-forget 投递，返回接收连接数。
pub(crate) fn cmd_publish(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 2 {
        return Reply::err("wrong number of arguments for 'publish'");
    }
    // EXEC 排水期排除执行连接自身（MultiState.executing 注释的实测语义）
    let exclude = if h.multi.executing.load(std::sync::atomic::Ordering::Acquire) {
        Some(h.pubsub.id)
    } else {
        None
    };
    let count = h.pubsub_manager.publish(&rest[0], &rest[1], exclude);
    Reply::Integer(count as i64)
}

/// PUBSUB subcommand：NUMSUB / CHANNELS / PATTERNS / NUMPAT
pub(crate) fn cmd_pubsub(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    let Some(sub) = rest.first() else {
        return Reply::err("wrong number of arguments for 'pubsub'");
    };
    // 子命令大小写不敏感（Command::name() 只小写命令名，参数保持原样）
    let sub = String::from_utf8_lossy(sub).to_lowercase();
    match sub.as_str() {
        "numsub" => {
            // Redis 形态：扁平数组 [ch1, n1, ch2, n2, ...]
            let pairs = h.pubsub_manager.numsub(&rest[1..]);
            let mut out = Vec::with_capacity(pairs.len() * 2);
            for (ch, n) in pairs {
                out.push(Reply::Bulk(Some(ch)));
                out.push(Reply::Integer(n as i64));
            }
            Reply::Array(out)
        }
        "channels" => {
            let pattern = rest.get(1).map(|v| v.as_slice());
            let names = h.pubsub_manager.active_channels(pattern);
            Reply::Array(names.into_iter().map(|n| Reply::Bulk(Some(n))).collect())
        }
        "patterns" | "numpat" => {
            let names = h.pubsub_manager.active_patterns();
            Reply::Array(names.into_iter().map(|n| Reply::Bulk(Some(n))).collect())
        }
        other => Reply::err(format!("unknown pubsub subcommand '{other}'")),
    }
}
