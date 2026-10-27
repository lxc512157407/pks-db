//! BATCH-138（plan70 Phase A）：Stream 命令面。
//!
//! 支持：XADD（NOMKSTREAM + MAXLEN/MINID 修剪）/ XLEN / XRANGE / XREVRANGE /
//! XREAD（COUNT；BLOCK 形态由 serve 层异步拦截，与 BLPOP 同机制）/ XDEL /
//! XTRIM。消费者组（XGROUP/XREADGROUP/XACK）不在 Phase A。
//!
//! 诚实边界：
//! - XDEL/XTRIM/XADD 修剪 = 全量重写（list 同款策略，非 radix-tree 节点删除）；
//! - MAXLEN/MINID 的 `~` 与 `=` 同语义（无采样近似，恒精确）；
//! - MULTI 内的 XREAD BLOCK 退化为非阻塞试读（serve 拦截不进事务，与 blpop 边界一致）。

use crate::codec::Reply;
use crate::handlers::RespHandler;
use crate::structures::{now_ms_u64, parse_bound, xadd_resolve_id, StreamEntry};

use super::dispatch::{check_not_reserved, ensure_ns, io};

fn upper(b: &[u8]) -> String {
    b.iter().map(|c| c.to_ascii_uppercase() as char).collect()
}

fn entry_id_string(ms: u64, seq: u64) -> Vec<u8> {
    format!("{}-{}", ms, seq).into_bytes()
}

/// 单条 entry 的 RESP 形：`*2 [id, [f v f v ...]]`。
pub(crate) fn entry_reply(e: &StreamEntry) -> Reply {
    let flat: Vec<Reply> = e
        .fields
        .iter()
        .flat_map(|(f, v)| [Reply::Bulk(Some(f.clone())), Reply::Bulk(Some(v.clone()))])
        .collect();
    Reply::Array(vec![
        Reply::Bulk(Some(entry_id_string(e.id_ms, e.id_seq))),
        Reply::Array(flat),
    ])
}

/// MAXLEN（保留尾 N 条）+ MINID（保留 id ≥ 界）复合修剪，就地修改。
fn apply_trim(entries: &mut Vec<StreamEntry>, max_len: Option<usize>, min_id: Option<(u64, u64)>) {
    if let Some(n) = max_len {
        if entries.len() > n {
            entries.drain(..entries.len() - n);
        }
    }
    if let Some(bound) = min_id {
        entries.retain(|e| (e.id_ms, e.id_seq) >= bound);
    }
}

/// XADD key [NOMKSTREAM] [MAXLEN|MINID [=|~] <n>] <*|id> field value [field value ...]
pub(crate) fn cmd_xadd(h: &RespHandler, rest: &[Vec<u8>]) -> Reply {
    let key = match rest.first() {
        Some(k) if rest.len() >= 4 => k,
        _ => return Reply::err("wrong number of arguments for 'xadd'"),
    };
    if check_not_reserved(key).is_err() {
        return Reply::err("key contains reserved prefix");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let mut i = 1;
    let mut nomkstream = false;
    let mut max_len: Option<usize> = None;
    let mut min_id: Option<(u64, u64)> = None;
    while i < rest.len() {
        match upper(&rest[i]).as_str() {
            "NOMKSTREAM" => nomkstream = true,
            "MAXLEN" | "MINID" => {
                let is_maxlen = rest[i].eq_ignore_ascii_case(b"MAXLEN");
                let mut j = i + 1;
                if j < rest.len() && (rest[j] == b"=" || rest[j] == b"~") {
                    j += 1;
                }
                let Some(raw) = rest.get(j) else {
                    return Reply::err("wrong number of arguments for 'xadd'");
                };
                if is_maxlen {
                    let Ok(n) = String::from_utf8_lossy(raw).parse::<usize>() else {
                        return Reply::err("value is not an integer or out of range");
                    };
                    max_len = Some(n);
                } else {
                    match parse_bound(raw, true) {
                        Some(b) => min_id = Some(b),
                        None => return Reply::err("Invalid stream ID specified as stream command argument"),
                    }
                }
                i = j;
            }
            "LIMIT" => {
                // 全量重写修剪策略下 LIMIT（近似修剪的精度控制）无意义
                return Reply::err("syntax error, LIMIT is not supported by this implementation");
            }
            _ => break,
        }
        i += 1;
    }
    let Some(id_raw) = rest.get(i) else {
        return Reply::err("wrong number of arguments for 'xadd'");
    };
    let id_str = String::from_utf8_lossy(id_raw).into_owned();
    let (req_ms, req_seq) = match StreamEntry::parse_id(&id_str) {
        Some(v) => v,
        None => return Reply::err("Invalid stream ID specified as stream command argument"),
    };
    if req_ms == 0 && req_seq == Some(0) {
        return Reply::err("The ID specified in XADD must be greater than 0-0");
    }
    let fields_raw = &rest[i + 1..];
    if fields_raw.is_empty() || fields_raw.len() % 2 != 0 {
        return Reply::err("wrong number of arguments for 'xadd'");
    }
    let fields: Vec<(Vec<u8>, Vec<u8>)> = fields_raw
        .chunks(2)
        .map(|p| (p[0].clone(), p[1].clone()))
        .collect();

    let mut entries = io(h).stream_load(key);
    if nomkstream && entries.is_empty() {
        return Reply::Bulk(None);
    }
    let (ms, seq) = match xadd_resolve_id(&entries, req_ms, req_seq, now_ms_u64()) {
        Some(v) => v,
        None => {
            return Reply::err(
                "The ID specified in XADD is equal or smaller than the target stream top item",
            )
        }
    };
    entries.push(StreamEntry { id_ms: ms, id_seq: seq, fields });
    apply_trim(&mut entries, max_len, min_id);
    match io(h).stream_store(key, &entries) {
        Ok(()) => {
            // XREAD 不消费数据：唤醒该 key 的全部等待读者（区别于 BLPOP 的
            // notify_one——流数据读后仍在，多个 BLOCK 读者都应见到新 entry）
            let db = h.db.load(std::sync::atomic::Ordering::Acquire);
            crate::blocking::key_notify_waiters(db, key);
            Reply::Bulk(Some(entry_id_string(ms, seq)))
        }
        Err(e) if e.contains("WRONGTYPE") => Reply::raw_err(e),
        Err(e) => Reply::err(format!("xadd failed: {e}")),
    }
}

pub(crate) fn cmd_xlen(h: &RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 1 {
        return Reply::err("wrong number of arguments for 'xlen'");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    Reply::Integer(io(h).stream_len(&rest[0]) as i64)
}

/// XRANGE key start end [COUNT n] / XREVRANGE key end start [COUNT n]（rev 时参数序对调）。
pub(crate) fn cmd_xrange(h: &RespHandler, rest: &[Vec<u8>], rev: bool) -> Reply {
    // 形态：key start end [COUNT n]（COUNT 组必须齐 2 参）
    let argc_ok = rest.len() == 3
        || (rest.len() == 5 && rest[3].eq_ignore_ascii_case(b"count"));
    if !argc_ok {
        return Reply::err(if rev {
            "wrong number of arguments for 'xrevrange'"
        } else {
            "wrong number of arguments for 'xrange'"
        });
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let (start_raw, end_raw) = if rev { (&rest[2], &rest[1]) } else { (&rest[1], &rest[2]) };
    let start = match parse_bound(start_raw, true) {
        Some(v) => v,
        None => return Reply::err("Invalid stream ID specified as stream command argument"),
    };
    let end = match parse_bound(end_raw, false) {
        Some(v) => v,
        None => return Reply::err("Invalid stream ID specified as stream command argument"),
    };
    let count = match rest.get(4) {
        Some(c) => match String::from_utf8_lossy(c).parse::<usize>() {
            Ok(n) => Some(n),
            Err(_) => return Reply::err("value is not an integer or out of range"),
        },
        None => None,
    };
    let entries = io(h).stream_load(&rest[0]);
    let lo = entries.partition_point(|e| (e.id_ms, e.id_seq) < start);
    let hi = entries.partition_point(|e| (e.id_ms, e.id_seq) <= end);
    let mut slice: Vec<StreamEntry> = entries[lo..hi].to_vec();
    if rev {
        slice.reverse();
    }
    if let Some(n) = count {
        slice.truncate(n);
    }
    Reply::Array(slice.iter().map(entry_reply).collect())
}

pub(crate) fn cmd_xdel(h: &RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() < 2 {
        return Reply::err("wrong number of arguments for 'xdel'");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let mut ids: Vec<(u64, u64)> = Vec::with_capacity(rest.len() - 1);
    for raw in &rest[1..] {
        match parse_bound(raw, true) {
            Some(v) => ids.push(v),
            None => return Reply::err("Invalid stream ID specified as stream command argument"),
        }
    }
    let mut entries = io(h).stream_load(&rest[0]);
    let before = entries.len();
    entries.retain(|e| !ids.contains(&(e.id_ms, e.id_seq)));
    if entries.len() != before {
        if let Err(e) = io(h).stream_store(&rest[0], &entries) {
            return Reply::err(format!("xdel failed: {e}"));
        }
    }
    Reply::Integer((before - entries.len()) as i64)
}

/// XTRIM key MAXLEN|MINID [=|~] threshold（返回删除条数）。
pub(crate) fn cmd_xtrim(h: &RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.len() != 3 && rest.len() != 4 {
        return Reply::err("wrong number of arguments for 'xtrim'");
    }
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let mut j = 2;
    if rest.len() == 4 {
        if rest[2] != b"=" && rest[2] != b"~" {
            return Reply::err("syntax error");
        }
        j = 3;
    }
    let max_len;
    let min_id;
    if rest[1].eq_ignore_ascii_case(b"MAXLEN") {
        match String::from_utf8_lossy(&rest[j]).parse::<usize>() {
            Ok(n) => max_len = Some(n),
            Err(_) => return Reply::err("value is not an integer or out of range"),
        }
        min_id = None;
    } else if rest[1].eq_ignore_ascii_case(b"MINID") {
        match parse_bound(&rest[j], true) {
            Some(b) => min_id = Some(b),
            None => return Reply::err("Invalid stream ID specified as stream command argument"),
        }
        max_len = None;
    } else {
        return Reply::err("syntax error");
    }
    let mut entries = io(h).stream_load(&rest[0]);
    let before = entries.len();
    apply_trim(&mut entries, max_len, min_id);
    if entries.len() != before {
        if let Err(e) = io(h).stream_store(&rest[0], &entries) {
            return Reply::err(format!("xtrim failed: {e}"));
        }
    }
    Reply::Integer((before - entries.len()) as i64)
}

// ── XREAD ────────────────────────────────────────────────────────────

/// XREAD 参数（解析产物；`$` 的 id 存 None = 取该流当前 top）。
pub(crate) struct XreadArgs {
    pub count: Option<usize>,
    pub block_ms: Option<u64>,
    pub streams: Vec<(Vec<u8>, Option<(u64, u64)>)>,
}

pub(crate) fn parse_xread_args(rest: &[Vec<u8>]) -> Result<XreadArgs, Reply> {
    let mut count = None;
    let mut block_ms = None;
    let mut i = 0;
    while i < rest.len() {
        match upper(&rest[i]).as_str() {
            "COUNT" => {
                count = rest
                    .get(i + 1)
                    .and_then(|v| String::from_utf8_lossy(v).parse::<usize>().ok());
                if count.is_none() {
                    return Err(Reply::err("value is not an integer or out of range"));
                }
                i += 2;
            }
            "BLOCK" => {
                block_ms = rest
                    .get(i + 1)
                    .and_then(|v| String::from_utf8_lossy(v).parse::<u64>().ok());
                if block_ms.is_none() {
                    return Err(Reply::err("timeout is not an integer or out of range"));
                }
                i += 2;
            }
            "STREAMS" => {
                i += 1;
                break;
            }
            _ => return Err(Reply::err("syntax error")),
        }
    }
    let tail = &rest[i..];
    if tail.is_empty() || tail.len() % 2 != 0 {
        return Err(Reply::err(
            "Unbalanced XREAD list of streams: for each stream key an ID or '$' must be specified",
        ));
    }
    let n = tail.len() / 2;
    let mut streams = Vec::with_capacity(n);
    for (k, id) in tail[..n].iter().zip(&tail[n..]) {
        let bound = if id == b"$" {
            None
        } else {
            match parse_bound(id, true) {
                Some(v) => Some(v),
                None => {
                    return Err(Reply::err(
                        "Invalid stream ID specified as stream command argument",
                    ))
                }
            }
        };
        streams.push((k.clone(), bound));
    }
    Ok(XreadArgs { count, block_ms, streams })
}

/// serve 层判定：该 XREAD 是否带 BLOCK（决定走异步拦截还是同步 dispatch）。
pub(crate) fn xread_has_block(rest: &[Vec<u8>]) -> bool {
    let mut i = 0;
    while i < rest.len() {
        if rest[i].eq_ignore_ascii_case(b"BLOCK") {
            return rest.get(i + 1).is_some();
        }
        i += 1;
    }
    false
}

/// `$` 边界解析：取该流当前 top（空流 = 0-0）。**必须在命令受理时调用一次
/// 并冻结**——BLOCK 循环里若惰性重解析，新 entry 会成为自己的边界被滤掉
/// （e2e 抓出的回归，Redis 语义：$ = 命令发出时的 top）。
fn resolve_bounds(h: &RespHandler, streams: &[(Vec<u8>, Option<(u64, u64)>)]) -> Vec<(u64, u64)> {
    streams
        .iter()
        .map(|(k, b)| {
            b.unwrap_or_else(|| {
                io(h)
                    .stream_load(k)
                    .last()
                    .map(|e| (e.id_ms, e.id_seq))
                    .unwrap_or((0, 0))
            })
        })
        .collect()
}

/// 非阻塞试读：任一流有新 entry → Some（只含有数据的流）；全空 → None。
/// `bounds` = 与 args.streams 等长的冻结边界（resolve_bounds 产物）。
fn xread_once(
    h: &RespHandler,
    args: &XreadArgs,
    bounds: &[(u64, u64)],
) -> Option<Vec<(Vec<u8>, Vec<StreamEntry>)>> {
    let mut out = Vec::new();
    for ((key, _), last) in args.streams.iter().zip(bounds) {
        let entries = io(h).stream_load(key);
        let mut matched: Vec<StreamEntry> = entries
            .iter()
            .filter(|e| (e.id_ms, e.id_seq) > *last)
            .cloned()
            .collect();
        if let Some(n) = args.count {
            matched.truncate(n);
        }
        if !matched.is_empty() {
            out.push((key.clone(), matched));
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

fn xread_reply(streams: Vec<(Vec<u8>, Vec<StreamEntry>)>) -> Reply {
    Reply::Array(
        streams
            .into_iter()
            .map(|(k, es)| {
                Reply::Array(vec![
                    Reply::Bulk(Some(k)),
                    Reply::Array(es.iter().map(entry_reply).collect()),
                ])
            })
            .collect(),
    )
}

/// 同步 dispatch 臂：非阻塞 XREAD（BLOCK 形态已被 serve 拦截；MULTI 场景
/// 落到这里退化为试读——诚实边界见模块注释）。
pub(crate) fn cmd_xread(h: &RespHandler, rest: &[Vec<u8>]) -> Reply {
    let args = match parse_xread_args(rest) {
        Ok(a) => a,
        Err(e) => return e,
    };
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let bounds = resolve_bounds(h, &args.streams);
    match xread_once(h, &args, &bounds) {
        Some(v) => xread_reply(v),
        None => Reply::NullArray,
    }
}

/// BLOCK 形态（serve 层调用）：试读 → 空则等 Notify → 超时回 null array。
pub(crate) async fn xread_block_wait(h: &RespHandler, rest: &[Vec<u8>]) -> Reply {
    let args = match parse_xread_args(rest) {
        Ok(a) => a,
        Err(e) => return e,
    };
    if let Err(e) = ensure_ns(h) {
        return e;
    }
    let keys: Vec<Vec<u8>> = args.streams.iter().map(|(k, _)| k.clone()).collect();
    let db = h.db.load(std::sync::atomic::Ordering::Acquire);
    // `$` 在此冻结（循环外）：受理时的 top，而非每圈重解析
    let bounds = resolve_bounds(h, &args.streams);
    let start = std::time::Instant::now();
    loop {
        if let Some(v) = xread_once(h, &args, &bounds) {
            return xread_reply(v);
        }
        let Some(ms) = args.block_ms else {
            return Reply::NullArray;
        };
        if ms == 0 {
            crate::blocking::wait_any(db, &keys).await;
            continue;
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn e(ms: u64, seq: u64) -> StreamEntry {
        StreamEntry { id_ms: ms, id_seq: seq, fields: vec![(b"k".to_vec(), b"v".to_vec())] }
    }

    #[test]
    fn resolve_id_full_auto() {
        let es = vec![e(100, 0), e(100, 1)];
        // 同毫秒 → seq+1；新毫秒 → 0
        assert_eq!(xadd_resolve_id(&es, 0, None, 100), Some((100, 2)));
        assert_eq!(xadd_resolve_id(&es, 0, None, 200), Some((200, 0)));
        // 时钟回拨兜底：now < last.ms 仍不低于 last
        assert_eq!(xadd_resolve_id(&es, 0, None, 50), Some((100, 2)));
    }

    #[test]
    fn resolve_id_semi_auto() {
        let es = vec![e(100, 3)];
        assert_eq!(xadd_resolve_id(&es, 100, None, 0), Some((100, 4)));
        assert_eq!(xadd_resolve_id(&es, 200, None, 0), Some((200, 0)));
        assert_eq!(xadd_resolve_id(&es, 99, None, 0), None); // ms 回退 → 拒绝
    }

    #[test]
    fn resolve_id_explicit() {
        let es = vec![e(100, 3)];
        assert_eq!(xadd_resolve_id(&es, 100, Some(4), 0), Some((100, 4)));
        assert_eq!(xadd_resolve_id(&es, 100, Some(3), 0), None); // 相等 → 拒绝
        assert_eq!(xadd_resolve_id(&es, 99, Some(9), 0), None); // 更小 → 拒绝
        assert_eq!(xadd_resolve_id(&[], 5, Some(0), 0), Some((5, 0))); // 首条显式
    }

    #[test]
    fn bounds_parse() {
        assert_eq!(parse_bound(b"-", true), Some((0, 0)));
        assert_eq!(parse_bound(b"+", false), Some((u64::MAX, u64::MAX)));
        assert_eq!(parse_bound(b"100", true), Some((100, 0))); // start 缺省 seq=0
        assert_eq!(parse_bound(b"100", false), Some((100, u64::MAX))); // end 缺省 seq=MAX
        assert_eq!(parse_bound(b"100-7", true), Some((100, 7)));
        assert_eq!(parse_bound(b"abc", true), None);
    }

    #[test]
    fn trim_maxlen_and_minid() {
        let mut es = vec![e(1, 0), e(2, 0), e(3, 0), e(4, 0)];
        apply_trim(&mut es, Some(2), None);
        assert_eq!(es.len(), 2);
        assert_eq!((es[0].id_ms, es[1].id_ms), (3, 4)); // 保留尾部
        let mut es2 = vec![e(1, 0), e(2, 0), e(3, 0)];
        apply_trim(&mut es2, None, Some((2, 0)));
        assert_eq!(es2.len(), 2);
        assert_eq!(es2[0].id_ms, 2);
    }

    #[test]
    fn xread_args_parse() {
        let mk = |v: &[&str]| v.iter().map(|s| s.as_bytes().to_vec()).collect::<Vec<_>>();
        let a = parse_xread_args(&mk(&["COUNT", "10", "BLOCK", "500", "STREAMS", "s1", "s2", "$", "0"])).unwrap();
        assert_eq!(a.count, Some(10));
        assert_eq!(a.block_ms, Some(500));
        assert_eq!(a.streams.len(), 2);
        assert_eq!(a.streams[0].1, None); // $
        assert_eq!(a.streams[1].1, Some((0, 0)));
        // 不平衡（key/id 数不齐）→ 报错
        assert!(parse_xread_args(&mk(&["STREAMS", "s1", "s2", "$"])).is_err());
    }
}
