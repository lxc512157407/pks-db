//! BATCH-139：消费者组命令面（plan70 Phase A+）。
//!
//! XGROUP CREATE/DESTROY、XREADGROUP（`>` 新消息 / 显式 id 读 PEL 投递 /
//! BLOCK）、XACK、XPENDING（最小面：汇总 + 区间明细）。XCLAIM/XAUTOCLAIM
//! 与 XINFO 不在本批（诚实边界，见 sgroup_io.rs 模块注释）。
//!
//! 关键语义（对齐 Redis）：
//! - `>` 只发 `last_delivered` 之后的 entry，且**逐条入 PEL**（读走即记
//!   账，ACK 前重读 `>` 不会重复发——但显式 id 重读 PEL 会再投递，
//!   deliveries+1）；
//! - BLOCK 的等待/唤醒与 XREAD 共用 (db,key) Notify（XADD 的
//!   `key_notify_waiters` 全员唤醒）；`$` 冻结语义不适用于 XREADGROUP
//!  （`>` 的边界是组内 last_delivered，天然持久）；
//! - 组不存在 ⇒ `NOGROUP` 错误（区别于 XREAD 的空回）。

use crate::codec::Reply;
use crate::handlers::RespHandler;
use crate::structures::{
    now_ms_u64, parse_bound, GroupState, PelEntry, StreamEntry,
};

use super::dispatch::{check_not_reserved, ensure_ns, io};
use super::stream_cmds::entry_reply;

fn err_nogroup(g: &[u8], k: &[u8]) -> Reply {
    Reply::raw_err(format!(
        "NOGROUP No such key '{}' or consumer group '{}'",
        String::from_utf8_lossy(k),
        String::from_utf8_lossy(g)
    ))
}

/// XREADGROUP 专属 NOGROUP（Redis 原文多一个尾缀；差分对拍抓出）。
fn err_nogroup_xread(g: &[u8], k: &[u8]) -> Reply {
    Reply::raw_err(format!(
        "NOGROUP No such key '{}' or consumer group '{}' in XREADGROUP with GROUP option",
        String::from_utf8_lossy(k),
        String::from_utf8_lossy(g)
    ))
}

// ── XGROUP ───────────────────────────────────────────────────────────

/// XGROUP CREATE key group [id|$] [MKSTREAM] / XGROUP DESTROY key group。
pub(crate) fn cmd_xgroup(h: &RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 3 {
        return Reply::err("wrong number of arguments for 'xgroup'");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let sub = rest[0].eq_ignore_ascii_case(b"create");
    let destroy = rest[0].eq_ignore_ascii_case(b"destroy");
    if !sub && !destroy {
        return Reply::err("syntax error, XGROUP supports CREATE/DESTROY only in this implementation");
    }
    let key = &rest[1];
    if check_not_reserved(key).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    let group = &rest[2];

    if destroy {
        let mut gs = io(h).sgroup_load(key);
        let before = gs.groups.len();
        gs.groups.retain(|g| g.name != *group);
        if gs.groups.len() == before {
            return Reply::Integer(0);
        }
        return match io(h).sgroup_store(key, &gs) {
            Ok(()) => Reply::Integer(1),
            Err(e) => Reply::err(format!("xgroup destroy failed: {e}")),
        };
    }

    // CREATE
    let mut mkstream = false;
    let mut id: Option<Vec<u8>> = None;
    for a in &rest[3..] {
        if a.eq_ignore_ascii_case(b"mkstream") {
            mkstream = true;
        } else if id.is_none() {
            id = Some(a.clone());
        } else {
            return Reply::err("syntax error");
        }
    }
    // 流存在性：MKSTREAM 可建空流；否则流必须已存在（Redis 原文错误）
    if io(h).stream_len(key) == 0 && !io(h).exists(crate::structures::TAG_STREAM, key) {
        if !mkstream {
            return Reply::err(
                "The XGROUP subcommand requires the key to exist. Note that for CREATE you may want to use the MKSTREAM option to create an empty stream automatically.",
            );
        }
        if let Err(e) = io(h).stream_ensure_empty(key) {
            return Reply::err(format!("xgroup mkstream failed: {e}"));
        }
    }
    let mut gs = io(h).sgroup_load(key);
    if gs.group(group).is_some() {
        return Reply::raw_err("BUSYGROUP Consumer Group name already exists");
    }
    // 起点：$ = 当前 top；显式 id 必须可解析
    let (ms, seq) = match id.as_deref() {
        None | Some(b"$") => {
            let top = io(h)
                .stream_load(key)
                .last()
                .map(|e| (e.id_ms, e.id_seq))
                .unwrap_or((0, 0));
            top
        }
        Some(raw) => match parse_bound(raw, true) {
            Some(v) => v,
            None => {
                return Reply::err(
                    "Invalid stream ID specified as stream command argument",
                )
            }
        },
    };
    gs.groups.push(GroupState {
        name: group.clone(),
        last_delivered_ms: ms,
        last_delivered_seq: seq,
        pel: Vec::new(),
    });
    match io(h).sgroup_store(key, &gs) {
        Ok(()) => Reply::ok(),
        Err(e) => Reply::err(format!("xgroup create failed: {e}")),
    }
}

// ── XACK / XPENDING ──────────────────────────────────────────────────

/// XACK key group id [id ...] → ACK 掉的条数（不在 PEL 的 id 不计）。
pub(crate) fn cmd_xack(h: &RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 3 {
        return Reply::err("wrong number of arguments for 'xack'");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let (key, group) = (&rest[0], &rest[1]);
    let mut ids = Vec::with_capacity(rest.len() - 2);
    for raw in &rest[2..] {
        match parse_bound(raw, true) {
            Some(v) => ids.push(v),
            None => {
                return Reply::err(
                    "Invalid stream ID specified as stream command argument",
                )
            }
        }
    }
    let mut gs = io(h).sgroup_load(key);
    let Some(g) = gs.group_mut(group) else {
        return err_nogroup(group, key);
    };
    let before = g.pel.len();
    g.pel.retain(|p| !ids.contains(&(p.id_ms, p.id_seq)));
    let acked = before - g.pel.len();
    if acked > 0 {
        if let Err(e) = io(h).sgroup_store(key, &gs) {
            return Reply::err(format!("xack failed: {e}"));
        }
    }
    Reply::Integer(acked as i64)
}

/// XPENDING key group [idle] [start end count] → 无区间 = 汇总；带区间 = 明细。
pub(crate) fn cmd_xpending(h: &RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'xpending'");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let (key, group) = (&rest[0], &rest[1]);
    let gs = io(h).sgroup_load(key);
    let Some(g) = gs.group(group) else {
        return err_nogroup(group, key);
    };
    // 汇总形（区间明细面要求正好 start/end/count 三参——最小面不支持 idle/consumer 过滤）
    if rest.len() == 2 {
        if g.pel.is_empty() {
            // Redis 形：[0, null, null, []]（第 4 项是空 consumers 数组，非 nil）
            return Reply::Array(vec![
                Reply::Integer(0),
                Reply::Bulk(None),
                Reply::Bulk(None),
                Reply::Array(vec![]),
            ]);
        }
        let mut min = (u64::MAX, u64::MAX);
        let mut max = (0u64, 0u64);
        for p in &g.pel {
            min = min.min((p.id_ms, p.id_seq));
            max = max.max((p.id_ms, p.id_seq));
        }
        let id_str = |v: (u64, u64)| Reply::Bulk(Some(format!("{}-{}", v.0, v.1).into_bytes()));
        // consumers 汇总：[[consumer, 条数], ...]（按名聚合计数）
        let mut names: Vec<Vec<u8>> = Vec::new();
        let mut counts: Vec<i64> = Vec::new();
        for p in &g.pel {
            match names.iter().position(|n| n == &p.consumer) {
                Some(i) => counts[i] += 1,
                None => {
                    names.push(p.consumer.clone());
                    counts.push(1);
                }
            }
        }
        let consumers = Reply::Array(
            names
                .iter()
                .zip(&counts)
                .map(|(n, c)| {
                    Reply::Array(vec![Reply::Bulk(Some(n.clone())), Reply::Integer(*c)])
                })
                .collect(),
        );
        Reply::Array(vec![
            Reply::Integer(g.pel.len() as i64),
            id_str(min),
            id_str(max),
            consumers,
        ])
    } else if rest.len() == 5 {
        let (Some(start), Some(end), Ok(count)) = (
            parse_bound(&rest[2], true),
            parse_bound(&rest[3], false),
            String::from_utf8_lossy(&rest[4]).parse::<usize>(),
        ) else {
            return Reply::err("syntax error");
        };
        let mut rows = Vec::new();
        for p in &g.pel {
            if rows.len() >= count {
                break;
            }
            let id = (p.id_ms, p.id_seq);
            if id >= start && id <= end {
                rows.push(Reply::Array(vec![
                    Reply::Bulk(Some(format!("{}-{}", p.id_ms, p.id_seq).into_bytes())),
                    Reply::Bulk(Some(p.consumer.clone())),
                    Reply::Integer((now_ms_u64().saturating_sub(p.delivered_at_ms)) as i64),
                    Reply::Integer(p.deliveries as i64),
                ]));
            }
        }
        Reply::Array(rows)
    } else {
        Reply::err("syntax error")
    }
}

// ── XREADGROUP ───────────────────────────────────────────────────────

/// XREADGROUP 参数。
pub(crate) struct XreadgroupArgs {
    pub count: Option<usize>,
    pub block_ms: Option<u64>,
    pub group: Vec<u8>,
    pub consumer: Vec<u8>,
    /// None = `>`（新消息）；Some(id) = 重读该 id 起的 PEL。
    pub pel_from: Option<(u64, u64)>,
    pub key: Vec<u8>,
}

pub(crate) fn parse_xreadgroup_args(rest: &[Vec<u8>]) -> Result<XreadgroupArgs, Reply> {
    // GROUP <group> <consumer> 必须在最前（Redis 语法）
    if rest.len() < 4 || !rest[0].eq_ignore_ascii_case(b"group") {
        return Err(Reply::err("syntax error"));
    }
    let group = rest[1].clone();
    let consumer = rest[2].clone();
    let mut count = None;
    let mut block_ms = None;
    let mut i = 3;
    while i < rest.len() {
        match rest[i].to_ascii_uppercase().as_slice() {
            b"COUNT" => {
                count = rest
                    .get(i + 1)
                    .and_then(|v| String::from_utf8_lossy(v).parse::<usize>().ok());
                if count.is_none() {
                    return Err(Reply::err("value is not an integer or out of range"));
                }
                i += 2;
            }
            b"BLOCK" => {
                block_ms = rest
                    .get(i + 1)
                    .and_then(|v| String::from_utf8_lossy(v).parse::<u64>().ok());
                if block_ms.is_none() {
                    return Err(Reply::err("timeout is not an integer or out of range"));
                }
                i += 2;
            }
            b"STREAMS" => {
                i += 1;
                break;
            }
            _ => return Err(Reply::err("syntax error")),
        }
    }
    // STREAMS 后必须正好 2 项：key + id（XREADGROUP 单流，Redis 多流不支持组）
    let tail = &rest[i..];
    if tail.len() != 2 {
        return Err(Reply::err("syntax error"));
    }
    let pel_from = if tail[1] == b">" {
        None
    } else {
        match parse_bound(&tail[1], true) {
            Some(v) => Some(v),
            None => {
                return Err(Reply::err(
                    "Invalid stream ID specified as stream command argument",
                ))
            }
        }
    };
    Ok(XreadgroupArgs { count, block_ms, group, consumer, pel_from, key: tail[0].clone() })
}

/// serve 层判定：XREADGROUP 是否带 BLOCK。
pub(crate) fn xreadgroup_has_block(rest: &[Vec<u8>]) -> bool {
    rest.iter()
        .any(|a| a.eq_ignore_ascii_case(b"block"))
        && parse_xreadgroup_args(rest).is_ok_and(|a| a.block_ms.is_some())
}

/// 单次消费尝试（两种模式共用核心）：
/// `>` = last_delivered 之后的 entry 逐条入 PEL 并推进 last_delivered；
/// 显式 id = PEL 中 ≥ id 的未 ACK 条目重投递（deliveries+1，不推进游标）。
/// 返回 None = 无可发（组/流状态正常，就是没数据）。
fn xreadgroup_once(h: &RespHandler, args: &XreadgroupArgs) -> Result<Option<Vec<StreamEntry>>, Reply> {
    let mut gs = io(h).sgroup_load(&args.key);
    let Some(g) = gs.group_mut(&args.group) else {
        return Err(err_nogroup_xread(&args.group, &args.key));
    };
    let entries = io(h).stream_load(&args.key);
    let mut delivered: Vec<StreamEntry> = Vec::new();
    match args.pel_from {
        None => {
            // `>`：新消息（last_delivered 之后）
            let last = (g.last_delivered_ms, g.last_delivered_seq);
            for e in &entries {
                if delivered.len() >= args.count.unwrap_or(usize::MAX) {
                    break;
                }
                if (e.id_ms, e.id_seq) > last {
                    g.pel.push(PelEntry {
                        id_ms: e.id_ms,
                        id_seq: e.id_seq,
                        consumer: args.consumer.clone(),
                        deliveries: 1,
                        delivered_at_ms: now_ms_u64(),
                    });
                    g.last_delivered_ms = e.id_ms;
                    g.last_delivered_seq = e.id_seq;
                    delivered.push(e.clone());
                }
            }
        }
        Some(from) => {
            // 重读 PEL：**精确 id 匹配**（非范围）——Redis 8.x 实测：传 0 这类
            // 不在 PEL 的 id 恒回空数组；只有恰好命中 PEL 条目的 id 才重投，
            // 且记到当前 consumer 名下（差分对拍三轮定案的语义）
            for p in g.pel.iter_mut() {
                if delivered.len() >= args.count.unwrap_or(usize::MAX) {
                    break;
                }
                if (p.id_ms, p.id_seq) == from {
                    p.consumer = args.consumer.clone();
                    p.deliveries += 1;
                    p.delivered_at_ms = now_ms_u64();
                    if let Some(e) = entries.iter().find(|e| (e.id_ms, e.id_seq) == (p.id_ms, p.id_seq)) {
                        delivered.push(e.clone());
                    }
                }
            }
        }
    }
    if delivered.is_empty() {
        return Ok(None);
    }
    io(h).sgroup_store(&args.key, &gs).map_err(|e| Reply::err(format!("xreadgroup failed: {e}")))?;
    Ok(Some(delivered))
}

fn xreadgroup_reply(key: &[u8], es: Vec<StreamEntry>) -> Reply {
    // Redis 形：key → [ [id, [f v ...]], ... ]（consumer 名不在回复里——
    // redis-cli --raw 的对照实测；consumer 只出现在 XPENDING 明细）
    Reply::Array(vec![
        Reply::Bulk(Some(key.to_vec())),
        Reply::Array(es.iter().map(entry_reply).collect()),
    ])
}

/// 同步 dispatch 臂（非 BLOCK；MULTI 内 BLOCK 退化为试读——与 XREAD 边界一致）。
pub(crate) fn cmd_xreadgroup(h: &RespHandler, rest: &[Vec<u8>]) -> Reply {
    let args = match parse_xreadgroup_args(rest) {
        Ok(a) => a,
        Err(e) => return e,
    };
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    match xreadgroup_once(h, &args) {
        Ok(Some(es)) => xreadgroup_reply(&args.key, es),
        // `>` 空回 null array（*-1；真 Redis --no-raw 实测 (nil)）。显式 id
        // 模式恒 [key, []]（empty array）——同实测：id 不在 PEL 也回数组形。
        Ok(None) if args.pel_from.is_some() => Reply::Array(vec![
            Reply::Bulk(Some(args.key.clone())),
            Reply::Array(vec![]),
        ]),
        Ok(None) => Reply::NullArray,
        Err(e) => e,
    }
}

/// BLOCK 形态（serve 层调用）：`>` 空则等 XADD 唤醒（组游标天然持久，
/// 无 `$` 冻结问题）；显式 id 读 PEL 空回不阻塞（Redis 同款：PEL 读不 BLOCK）。
pub(crate) async fn xreadgroup_block_wait(h: &RespHandler, rest: &[Vec<u8>]) -> Reply {
    let args = match parse_xreadgroup_args(rest) {
        Ok(a) => a,
        Err(e) => return e,
    };
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let start = std::time::Instant::now();
    loop {
        match xreadgroup_once(h, &args) {
            Ok(Some(es)) => return xreadgroup_reply(&args.key, es),
            Err(e) => return e,
            Ok(None) => {}
        }
        // 显式 id 模式：PEL 读空立即回（不阻塞）
        let Some(ms) = args.block_ms.filter(|_| args.pel_from.is_none()) else {
            return cmd_xreadgroup(h, rest);
        };
        if ms == 0 {
            crate::blocking::wait_any(
                h.db.load(std::sync::atomic::Ordering::Acquire),
                &[args.key.clone()],
            )
            .await;
            continue;
        }
        let elapsed = start.elapsed().as_millis() as u64;
        if elapsed >= ms {
            return Reply::NullArray;
        }
        let remain = std::time::Duration::from_millis(ms - elapsed);
        if tokio::time::timeout(
            remain,
            crate::blocking::wait_any(
                h.db.load(std::sync::atomic::Ordering::Acquire),
                &[args.key.clone()],
            ),
        )
        .await
        .is_err()
        {
            return Reply::NullArray;
        }
    }
}
