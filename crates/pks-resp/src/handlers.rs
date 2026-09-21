//! RESP 命令处理：命令分发 → PksEngine 调用 → Reply。
//!
//! P1 命令面（见 lib.rs 边界）：PING/ECHO/GET/SET/DEL/EXISTS/DBSIZE/KEYS/
//! SCAN/SELECT/QUIT/COMMAND。全部映射到单一 namespace `"resp"`。

use pks_bitcask::bitcask::engine::PksEngine;

use crate::codec::{Command, Reply};

/// P1 固定 namespace（db index 映射留 P2，见 lib.rs）
pub const RESP_NS: &str = "resp";

/// SCAN 游标语义（P1）：全量小库直扫，游标恒 0（一轮完成）。
/// MATCH/COUNT 参数接受但 COUNT 生效、MATCH 留 P2（正则面待评估）。
pub struct RespHandler {
    pub(crate) engine: std::sync::Arc<PksEngine>,
    /// ensure_ns 一次性缓存：namespace 建好后不再重复 create_namespace
    ///（v7d 实测：每 SET 走一次 create_namespace 使 SET 掉到 ~1.3K ops/s；
    /// 加缓存后 SET ~144K@16 并发，resp_p2_bench 2026-09-20）
    /// Arc 共享：缓存语义属于引擎（ns 是否已建），不随 clone_shallow 每连接重置
    pub(crate) ns_ready: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// TTL 内存索引：只记**带 TTL** 的 key（deadline_ms）。绝大多数 key 无
    /// TTL——GET 热路径先查此表，miss 即免掉一次引擎 TTL 键点查（每 GET
    /// 两次引擎 get 各过一遍 advise_all，实测把 GET 从 3.9M 压到 2.5M）。
    /// 引擎内 TAG_TTL 键仍是持久真身（重启/多进程不漂移），此表纯加速。
    /// 清理三途径：过期删除时 / PERSIST 时 / DEL 级联时。
    ///（P2 单进程内存态：无跨进程失效问题；持久化多进程形态需上锁协议，留 P4）
    pub(crate) ttl_index: std::sync::Arc<parking_lot::RwLock<std::collections::HashMap<Vec<u8>, u64>>>,
    /// TTL 索引空表免锁快判：false = 索引无任何 TTL key，GET 热路径连
    /// RwLock 读锁都不拿（A.9：读锁本身把 GET 从 3.4M 压到 2.4M）。
    /// 维护点：ttl_set 置 true；索引清空时回 false（过期/PERSIST/DEL）。
    /// 与 RwLock 的一致性：置 true 在拿写锁**前**（宁可多拿一次锁不可漏判），
    /// 回 false 在拿写锁**后**（索引确已空）——false 判定永远保守安全。
    pub(crate) ttl_any: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl RespHandler {
    pub fn new(engine: std::sync::Arc<PksEngine>) -> Self {
        Self {
            engine,
            ns_ready: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            ttl_index: std::sync::Arc::new(parking_lot::RwLock::new(std::collections::HashMap::new())),
            ttl_any: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// 首次写时惰性建 namespace（幂等：已存在不算错——create_namespace 对
    /// 重复创建返回 NamespaceExists，insert 则要求 ns 先存在）
    pub(crate) fn ensure_ns(&self) -> Result<(), String> {
        // 快路径：建好后永不再调（create_namespace 每次写 ns frame，热路径禁不起）
        if self.ns_ready.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(());
        }
        match self.engine.create_namespace(RESP_NS) {
            Ok(()) => {
                self.ns_ready.store(true, std::sync::atomic::Ordering::Release);
                Ok(())
            }
            Err(pks_bitcask::bitcask::EngineError::NamespaceExists(_)) => {
                self.ns_ready.store(true, std::sync::atomic::Ordering::Release);
                Ok(())
            }
            Err(e) => Err(format!("namespace create failed: {e:?}")),
        }
    }

    /// 分发一条命令
    pub fn dispatch(&self, cmd: &Command) -> Reply {
        let name = cmd.name();
        let args = &cmd.args;
        // arity 检查辅助（命令名之后的参数数）
        let rest = if args.is_empty() { &args[..] } else { &args[1..] };

        match name.as_str() {
            "" => Reply::err("empty command"),
            "ping" => self.cmd_ping(rest),
            "echo" => match rest.first() {
                Some(msg) => Reply::Bulk(Some(msg.clone())),
                None => Reply::err("wrong number of arguments for 'echo'"),
            },
            "set" => self.cmd_set(rest),
            "exists" => self.cmd_exists(rest),
            // get/del/keys/scan/dbsize 走 commands_ext 的 TTL 感知/内部键过滤版
            // 兼容单库语义：SELECT 0 通过，其他 db 拒绝（P2 做 16 库映射）
            "select" => match rest.first() {
                Some(idx) if idx == b"0" => Reply::ok(),
                Some(_) => Reply::Error("ERR DB index is out of range".into()),
                None => Reply::err("wrong number of arguments for 'select'"),
            },
            "command" => Reply::Array(vec![Reply::Simple(
                "ping echo get set del exists dbsize keys scan select quit command".into(),
            )]),
            // QUIT 回 +OK（连接关闭由 serve 层处理——它看命令名）
            "quit" => Reply::ok(),
            // 扩展命令（Hash/List/Set/ZSet/TTL/字符串扩展 + TTL 感知核心命令）：转发到 commands_ext
            _ => {
                if let Some(reply) = crate::commands_ext::dispatch(self, &name, rest) {
                    return reply;
                }
                Reply::err(format!("unknown command '{name}'"))
            }
        }
    }

    fn cmd_ping(&self, rest: &[Vec<u8>]) -> Reply {
        match rest.first() {
            Some(msg) => Reply::Bulk(Some(msg.clone())),
            None => Reply::Simple("PONG".into()),
        }
    }

    fn cmd_get(&self, rest: &[Vec<u8>]) -> Reply {
        let Some(key) = rest.first() else {
            return Reply::err("wrong number of arguments for 'get'");
        };
        if rest.len() > 1 {
            return Reply::err("wrong number of arguments for 'get'");
        }
        match self.engine.get(RESP_NS, key) {
            Ok(Some(v)) => Reply::Bulk(Some(v)),
            // 空库语义：namespace 未建或 key 不存在都返回 nil（Redis 契约）
            Ok(None) | Err(_) => Reply::Bulk(None),
        }
    }

    fn cmd_set(&self, rest: &[Vec<u8>]) -> Reply {
        if rest.len() != 2 {
            return Reply::err("wrong number of arguments for 'set'");
        }
        if let Err(e) = self.ensure_ns() {
            return Reply::err(e);
        }
        match self.engine.insert(RESP_NS, &rest[0], &rest[1]) {
            Ok(_) => Reply::ok(),
            Err(e) => Reply::err(format!("set failed: {e:?}")),
        }
    }

    fn cmd_del(&self, rest: &[Vec<u8>]) -> Reply {
        if rest.is_empty() {
            return Reply::err("wrong number of arguments for 'del'");
        }
        let mut deleted: i64 = 0;
        for key in rest {
            match self.engine.remove(RESP_NS, key) {
                Ok(true) => deleted += 1,
                // 空库 DEL = 0（Redis 契约：删除不存在 key 不是错误）
                Ok(false) | Err(_) => {}
            }
        }
        Reply::Integer(deleted)
    }

    fn cmd_exists(&self, rest: &[Vec<u8>]) -> Reply {
        if rest.is_empty() {
            return Reply::err("wrong number of arguments for 'exists'");
        }
        let mut count: i64 = 0;
        for key in rest {
            match self.engine.get(RESP_NS, key) {
                Ok(Some(_)) => count += 1,
                // 空库 EXISTS = 0
                Ok(None) | Err(_) => {}
            }
        }
        Reply::Integer(count)
    }

    fn cmd_dbsize(&self) -> Reply {
        match self.engine.record_count(RESP_NS) {
            Ok(n) => Reply::Integer(n as i64),
            Err(_) => Reply::Integer(0), // namespace 不存在视作空库
        }
    }

    fn cmd_keys(&self) -> Reply {
        match self.engine.iter(RESP_NS) {
            Ok(pairs) => Reply::Array(
                pairs
                    .into_iter()
                    .map(|(k, _)| Reply::Bulk(Some(k)))
                    .collect(),
            ),
            Err(_) => Reply::Array(vec![]),
        }
    }

    /// SCAN cursor [MATCH pat] [COUNT n]——P1：游标恒 0 一轮完成；
    /// COUNT 生效（默认 10，上限 1000）；MATCH 留 P2（暂忽略并在无 MATCH 时语义精确）
    fn cmd_scan(&self, rest: &[Vec<u8>]) -> Reply {
        if rest.is_empty() {
            return Reply::err("wrong number of arguments for 'scan'");
        }
        // 游标必须是 "0"（P1 一轮完成；非 0 直接从头发起——幂等安全）
        let mut count = 10usize;
        let mut i = 1;
        while i < rest.len() {
            let arg = String::from_utf8_lossy(&rest[i]).to_lowercase();
            match arg.as_str() {
                "count" => {
                    let Some(v) = rest.get(i + 1) else {
                        return Reply::err("syntax error");
                    };
                    match String::from_utf8_lossy(v).parse::<usize>() {
                        Ok(n) if n > 0 => count = n.min(1000),
                        _ => return Reply::err("value is not an integer or out of range"),
                    }
                    i += 2;
                }
                "match" => {
                    // P2：接受参数但忽略（redis-cli SCAN 默认全量，不影响冒烟）
                    i += 2;
                }
                _ => return Reply::err("syntax error"),
            }
        }
        let keys = match self.engine.iter(RESP_NS) {
            Ok(pairs) => pairs.into_iter().map(|(k, _)| k).take(count).collect(),
            // 空库 SCAN：游标 0 + 空数组（Redis 契约）
            Err(_) => vec![],
        };        Reply::Array(vec![
            Reply::Bulk(Some(b"0".to_vec())), // 游标 0 = 完
            Reply::Array(keys.into_iter().map(|k| Reply::Bulk(Some(k))).collect()),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handler() -> RespHandler {
        RespHandler::new(std::sync::Arc::new(PksEngine::open_ephemeral().unwrap()))
    }

    fn cmd(parts: &[&str]) -> Command {
        Command {
            args: parts.iter().map(|p| p.as_bytes().to_vec()).collect(),
        }
    }

    /// PING → +PONG
    #[test]
    fn ping_pong() {
        let h = handler();
        assert_eq!(h.dispatch(&cmd(&["PING"])).encode(), b"+PONG\r\n");
    }

    /// PING msg → $msg
    #[test]
    fn ping_message() {
        let h = handler();
        assert_eq!(h.dispatch(&cmd(&["PING", "hi"])).encode(), b"$2\r\nhi\r\n");
    }

    /// SET/GET/DEL 往返（ephemeral 引擎全链）
    #[test]
    fn set_get_del_roundtrip() {
        let h = handler();
        assert_eq!(h.dispatch(&cmd(&["SET", "k1", "v1"])).encode(), b"+OK\r\n");
        assert_eq!(h.dispatch(&cmd(&["GET", "k1"])).encode(), b"$2\r\nv1\r\n");
        assert_eq!(h.dispatch(&cmd(&["DEL", "k1"])).encode(), b":1\r\n");
        assert_eq!(h.dispatch(&cmd(&["GET", "k1"])).encode(), b"$-1\r\n");
    }

    /// GET 不存在 → nil bulk
    #[test]
    fn get_missing_nil() {
        let h = handler();
        assert_eq!(h.dispatch(&cmd(&["GET", "nope"])).encode(), b"$-1\r\n");
    }

    /// EXISTS 多 key 计数
    #[test]
    fn exists_counts() {
        let h = handler();
        h.dispatch(&cmd(&["SET", "a", "1"]));
        h.dispatch(&cmd(&["SET", "b", "2"]));
        assert_eq!(h.dispatch(&cmd(&["EXISTS", "a", "b", "zzz"])).encode(), b":2\r\n");
    }

    /// DBSIZE 随写增长
    #[test]
    fn dbsize() {
        let h = handler();
        assert_eq!(h.dispatch(&cmd(&["DBSIZE"])).encode(), b":0\r\n");
        h.dispatch(&cmd(&["SET", "x", "1"]));
        assert_eq!(h.dispatch(&cmd(&["DBSIZE"])).encode(), b":1\r\n");
    }

    /// KEYS 返回全部 key（iter 顺序不保证插入序——shard 并发写序，集合比较）
    #[test]
    fn keys_lists() {
        let h = handler();
        h.dispatch(&cmd(&["SET", "k1", "v"]));
        h.dispatch(&cmd(&["SET", "k2", "v"]));
        let r = h.dispatch(&cmd(&["KEYS"])).encode();
        let s = String::from_utf8(r).unwrap();
        assert!(s.starts_with("*2\r\n"), "应有 2 个 key: {s}");
        assert!(s.contains("$2\r\nk1\r\n"), "应含 k1: {s}");
        assert!(s.contains("$2\r\nk2\r\n"), "应含 k2: {s}");
    }

    /// SCAN 形态：[cursor, [keys...]]，COUNT 生效（iter 顺序不保证插入序——
    /// shard 并发写序，Redis 对 KEYS/SCAN 顺序也无契约，断言按集合比较）
    #[test]
    fn scan_shape_and_count() {
        let h = handler();
        for i in 0..5 {
            h.dispatch(&cmd(&["SET", &format!("k{i}"), "v"]));
        }
        let r = h.dispatch(&cmd(&["SCAN", "0", "COUNT", "3"])).encode();
        // 前缀形态：*2\r\n$1\r\n0\r\n*3\r\n（15 字节）+ 3 个 bulk（$2\r\nkN\r\n = 8 字节）
        assert_eq!(&r[..15], b"*2\r\n$1\r\n0\r\n*3\r\n");
        assert_eq!(r.len(), 15 + 3 * 8);
    }

    /// SELECT 0 过 / SELECT 1 拒绝
    #[test]
    fn select_semantics() {
        let h = handler();
        assert_eq!(h.dispatch(&cmd(&["SELECT", "0"])).encode(), b"+OK\r\n");
        assert_eq!(
            h.dispatch(&cmd(&["SELECT", "1"])).encode(),
            b"-ERR DB index is out of range\r\n"
        );
    }

    /// 未知命令 → ERR
    #[test]
    fn unknown_command() {
        let h = handler();
        // ZADD 等已是实现命令——未知命令样本换未实现的命令名；
        // name() 小写化回显属当前实现痕迹（原版注释已定性）
        assert_eq!(
            h.dispatch(&cmd(&["NOTACOMMAND"])).encode(),
            b"-ERR unknown command 'notacommand'\r\n"
        );
    }

    /// arity 错误
    #[test]
    fn arity_errors() {
        let h = handler();
        assert_eq!(
            h.dispatch(&cmd(&["GET"])).encode(),
            b"-ERR wrong number of arguments for 'get'\r\n"
        );
        assert_eq!(
            h.dispatch(&cmd(&["SET", "only-key"])).encode(),
            b"-ERR wrong number of arguments for 'set'\r\n"
        );
    }

    /// ECHO 回显
    #[test]
    fn echo() {
        let h = handler();
        assert_eq!(h.dispatch(&cmd(&["ECHO", "hello"])).encode(), b"$5\r\nhello\r\n");
    }

    /// FLUSH 拒绝（P1 边界）
    #[test]
    fn flush_disabled() {
        let h = handler();
        let r = h.dispatch(&cmd(&["FLUSHALL"])).encode();
        assert_eq!(&r[..4], b"-ERR");
    }

    /// 命令名大小写不敏感（Redis 契约）
    #[test]
    fn case_insensitive() {
        let h = handler();
        assert_eq!(h.dispatch(&cmd(&["pInG"])).encode(), b"+PONG\r\n");
    }
}
