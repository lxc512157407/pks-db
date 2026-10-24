//! RESP 命令处理：命令分发 → PksEngine 调用 → Reply。
//!
//! P1 命令面（见 lib.rs 边界）：PING/ECHO/GET/SET/DEL/EXISTS/DBSIZE/KEYS/
//! SCAN/SELECT/QUIT/COMMAND。全部映射到单一 namespace `"resp"`。

use pks_bitcask::bitcask::engine::PksEngine;

use crate::codec::{Command, Reply};

/// P1 固定 namespace（db index 映射留 P2，见 lib.rs）
pub const RESP_NS: &str = "resp";

/// SELECT 16 库映射（A.19）：db0 = `resp`（沿用既有持久化数据，全部历史
/// 测试零改动），db1-15 = `resp/dbN`。Redis 默认 16 库。
pub(crate) const DB_NS: [&str; 16] = [
    "resp",
    "resp/db1",
    "resp/db2",
    "resp/db3",
    "resp/db4",
    "resp/db5",
    "resp/db6",
    "resp/db7",
    "resp/db8",
    "resp/db9",
    "resp/db10",
    "resp/db11",
    "resp/db12",
    "resp/db13",
    "resp/db14",
    "resp/db15",
];

/// SCAN 游标语义（P1）：全量小库直扫，游标恒 0（一轮完成）。
/// MATCH/COUNT 参数接受但 COUNT 生效、MATCH 留 P2（正则面待评估）。
pub struct RespHandler {
    pub(crate) engine: std::sync::Arc<PksEngine>,
    /// ensure_ns 一次性缓存（A.19 位掩码版）：bit i = `resp/dbi` 已建。
    ///（v7d 实测：每 SET 走一次 create_namespace 使 SET 掉到 ~1.3K ops/s；
    /// 加缓存后 SET ~144K@16 并发，resp_p2_bench 2026-09-20）
    /// Arc 共享：缓存语义属于引擎（ns 是否已建），不随 clone_shallow 每连接重置
    pub(crate) ns_created: std::sync::Arc<std::sync::atomic::AtomicU16>,
    /// TTL 内存索引：只记**带 TTL** 的 key（deadline_ms），**按 db 分桶**
    ///（A.19：db0 与 db1 的同名 key TTL 互不串扰）。
    /// 绝大多数 key 无 TTL——GET 热路径先查此表，miss 即免掉一次引擎 TTL 键
    /// 点查（实测把 GET 从 3.9M 压到 2.5M）。
    /// 引擎内 TAG_TTL 键仍是持久真身（重启/多进程不漂移，且天然 per-db），
    /// 此表纯加速。清理三途径：过期删除时 / PERSIST 时 / DEL 级联时。
    ///（P2 单进程内存态：无跨进程失效问题；持久化多进程形态需上锁协议，留 P4）
    pub(crate) ttl_index:
        std::sync::Arc<parking_lot::RwLock<std::collections::HashMap<u8, std::collections::HashMap<Vec<u8>, u64>>>>,
    /// TTL 索引空表免锁快判：false = 索引无任何 TTL key，GET 热路径连
    /// RwLock 读锁都不拿（A.9：读锁本身把 GET 从 3.4M 压到 2.4M）。
    /// 维护点：ttl_set 置 true；索引清空时回 false（过期/PERSIST/DEL）。
    /// 与 RwLock 的一致性：置 true 在拿写锁**前**（宁可多拿一次锁不可漏判），
    /// 回 false 在拿写锁**后**（索引确已空）——false 判定永远保守安全。
    pub(crate) ttl_any: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// SHUTDOWN 优雅关闭信号（A.11）：dispatch 层收到 SHUTDOWN 后置位，
    /// serve 层 ticker 轮询到即 flush 引擎并退出进程路径。Arc 共享
    /// （clone_shallow 第五 Arc）。
    pub(crate) shutdown: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// MULTI/EXEC 连接级状态（A.16 桥接）：Some(queue) = MULTI 态。
    /// **非 Arc**——队列是连接私有语义（Redis 每连接独立事务），clone_shallow
    /// 时 fresh（见 serve.rs）。
    pub(crate) multi: crate::commands_ext::MultiState,
    /// Pub/Sub 全局管理器（A.17 桥接）：进程级单例，channel/pattern 订阅索引
    /// 全局可见（SUBSCRIBE A 连接、PUBLISH B 连接）。Arc 共享。
    pub(crate) pubsub_manager: std::sync::Arc<crate::commands_ext::PubSubManager>,
    /// 本连接 Pub/Sub 状态（订阅 token + 消息收发端）。**非 Arc**——连接私有，
    /// clone_shallow 时 fresh；断连由 connection_loop cleanup_conn 剪除。
    pub(crate) pubsub: crate::commands_ext::PubSubState,
    /// 共享口令（A.18 AUTH 桥接，requirepass 语义）：Some = 启用认证。
    /// 服务器级配置，clone_shallow 随连接克隆。
    pub(crate) auth_token: Option<String>,
    /// 本连接认证态（A.18）。**非 Arc**——连接私有，clone_shallow fresh=false
    ///（每连接须重新 AUTH，Redis 同款）。AtomicBool 适配 &self 分发路径。
    pub(crate) authenticated: std::sync::atomic::AtomicBool,
    /// 本连接当前库（A.19 SELECT 映射，0-15）。**非 Arc**——连接私有，
    /// clone_shallow fresh=0（Redis 每连接独立 db 游标）。
    pub(crate) db: std::sync::atomic::AtomicU8,
    /// 本连接名（A.20 CLIENT SETNAME）。连接私有，clone_shallow fresh=None。
    pub(crate) client_name: parking_lot::Mutex<Option<String>>,
    /// 服务器级内存配置（BATCH-108 maxmemory/淘汰）：Arc 共享——CONFIG SET
    /// 对所有连接即时生效（Redis 语义）。
    pub(crate) mem: std::sync::Arc<crate::commands_ext::MemoryState>,
}

impl RespHandler {
    pub fn new(engine: std::sync::Arc<PksEngine>) -> Self {
        Self::with_pubsub(engine, crate::commands_ext::PubSubManager::new())
    }

    /// 带共享 PubSubManager 的构造（A.17）：同一进程内所有连接共享一个
    /// manager——SUBSCRIBE A 连接、PUBLISH B 连接需要全局可见。
    pub fn with_pubsub(
        engine: std::sync::Arc<PksEngine>,
        pubsub_manager: std::sync::Arc<crate::commands_ext::PubSubManager>,
    ) -> Self {
        Self {
            engine,
            ns_created: std::sync::Arc::new(std::sync::atomic::AtomicU16::new(0)),
            ttl_index: std::sync::Arc::new(parking_lot::RwLock::new(std::collections::HashMap::new())),
            ttl_any: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            shutdown: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            multi: crate::commands_ext::MultiState::default(),
            pubsub_manager,
            pubsub: crate::commands_ext::PubSubState::new(),
            auth_token: None,
            authenticated: std::sync::atomic::AtomicBool::new(false),
            db: std::sync::atomic::AtomicU8::new(0),
            client_name: parking_lot::Mutex::new(None),
            mem: std::sync::Arc::new(crate::commands_ext::MemoryState::new()),
        }
    }

    /// 当前连接的 namespace（A.19）
    #[inline]
    pub(crate) fn db_ns(&self) -> &'static str {
        DB_NS[self.db.load(std::sync::atomic::Ordering::Acquire) as usize]
    }

    /// 首次写时惰性建 namespace（幂等：已存在不算错——create_namespace 对
    /// 重复创建返回 NamespaceExists，insert 则要求 ns 先存在）。
    /// A.19：按当前 db 建，位掩码缓存（fetch_or 并发安全）。
    pub(crate) fn ensure_ns(&self) -> Result<(), String> {
        use std::sync::atomic::Ordering;
        let db = self.db.load(Ordering::Acquire) as u16;
        let bit = 1u16 << db;
        // 快路径：建好后永不再调（create_namespace 每次写 ns frame，热路径禁不起）
        if self.ns_created.load(Ordering::Acquire) & bit != 0 {
            return Ok(());
        }
        match self.engine.create_namespace(self.db_ns()) {
            Ok(()) => {
                self.ns_created.fetch_or(bit, Ordering::Release);
                Ok(())
            }
            Err(pks_bitcask::bitcask::EngineError::NamespaceExists(_)) => {
                self.ns_created.fetch_or(bit, Ordering::Release);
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

        // A.18 认证拦截必须在一切拦截之前——未认证连接仅 AUTH/QUIT 可用
        //（真 Redis 实测：PING 也回 -NOAUTH）。消息与 Redis 8.10.2 逐字对齐。
        if self.auth_token.is_some()
            && !self.authenticated.load(std::sync::atomic::Ordering::Acquire)
            && !matches!(name.as_str(), "auth" | "quit")
        {
            return Reply::Error("NOAUTH Authentication required.".into());
        }

        // A.17 Pub/Sub 拦截必须在 MULTI 拦截之前——订阅态白名单外的命令
        // （含 SET/GET 原生分支）直接拒绝；MULTI 内订阅类命令放行入队
        //（真 Redis 实测：MULTI,SUBSCRIBE 返 +QUEUED，EXEC 时执行）。
        if let Some(reply) = crate::commands_ext::pubsub_intercept(self, &name, rest) {
            return reply;
        }

        // A.16 MULTI 态拦截必须在原生分支之前——SET/GET/DEL 等走 self.cmd_*，
        // 不拦会把事务内命令直接落库（绕过入队）。
        if let Some(queued) = crate::commands_ext::multi_intercept(self, &name, rest) {
            return queued;
        }

        // BATCH-108：maxmemory 闸门（写在 MULTI 拦截之后——入队命令不占内存，
        // EXEC 逐条重入 dispatch 时才判定）。超限且无法淘汰 → OOM，命令不执行。
        if let Some(reply) = crate::commands_ext::memory_gate(self, &name, rest) {
            return reply;
        }

        // BATCH-126：per-key 访问统计（LRU/LFU 真实化）。放在闸门放行之后——
        // 入队（QUEUED）/认证拒绝/订阅态拒绝/OOM 都不构成访问；淘汰在上一行
        // 已完成，选择器读的是本命令之前的统计（语义正确）。db = 连接当前库。
        {
            let touch_db = self.db.load(std::sync::atomic::Ordering::Acquire);
            for k in crate::commands_ext::touched_keys(&name, rest) {
                self.mem.access_touch(touch_db, k);
            }
        }

        // BATCH-132：WATCH CAS 的版本戳记账——写命令执行后对本次触及的 key
        // 递增全局版本（`crate::watch`）。放在命令执行之后：失败（参数错误等）
        // 不应让 WATCH 误判被改动；写入面判定由 `is_key_write_cmd` 承担。
        let reply = match name.as_str() {
            "" => Reply::err("empty command"),
            "ping" => self.cmd_ping(rest),
            "echo" => match rest.first() {
                Some(msg) => Reply::Bulk(Some(msg.clone())),
                None => Reply::err("wrong number of arguments for 'echo'"),
            },
            "set" => self.cmd_set(rest),
            "exists" => self.cmd_exists(rest),
            // A.19：SELECT 16 库映射——db 游标连接私有，库间经 namespace 隔离
            "select" => self.cmd_select(rest),
            "command" => match crate::commands_ext::command_dispatch(rest) {
                // COMMAND COUNT 返回计数；其余形态维持简化应答（P1 形态）
                Reply::Integer(n) => Reply::Integer(n),
                _ => Reply::Array(vec![Reply::Simple(
                    "ping echo get set del exists dbsize keys scan select quit command".into(),
                )]),
            },
            // QUIT 回 +OK（连接关闭由 serve 层处理——它看命令名）
            "quit" => Reply::ok(),
            // 扩展命令（Hash/List/Set/ZSet/TTL/字符串扩展 + TTL 感知核心命令）：转发到 commands_ext
            _ => match crate::commands_ext::dispatch(self, &name, rest) {
                Some(reply) => reply,
                None => Reply::err(format!("unknown command '{name}'")),
            },
        };
        if !matches!(reply, Reply::Error(_)) {
            crate::watch::bump_for_write(self, &name, rest);
        }
        reply
    }

    fn cmd_ping(&self, rest: &[Vec<u8>]) -> Reply {
        match rest.first() {
            Some(msg) => Reply::Bulk(Some(msg.clone())),
            None => Reply::Simple("PONG".into()),
        }
    }

    /// SELECT db-index（A.19）：0-15 改连接 db 游标。错误消息与真 Redis
    /// 8.10.2 实测逐字对齐：越界/负数 → "DB index is out of range"；
    /// 非数字 → "value is not an integer or out of range"。
    fn cmd_select(&self, rest: &[Vec<u8>]) -> Reply {
        let Some(arg) = rest.first() else {
            return Reply::err("wrong number of arguments for 'select'");
        };
        let Ok(idx) = String::from_utf8_lossy(arg).parse::<i64>() else {
            return Reply::err("value is not an integer or out of range");
        };
        if !(0..=15).contains(&idx) {
            return Reply::err("DB index is out of range");
        }
        self.db
            .store(idx as u8, std::sync::atomic::Ordering::Release);
        Reply::ok()
    }

    fn cmd_get(&self, rest: &[Vec<u8>]) -> Reply {
        let Some(key) = rest.first() else {
            return Reply::err("wrong number of arguments for 'get'");
        };
        if rest.len() > 1 {
            return Reply::err("wrong number of arguments for 'get'");
        }
        match self.engine.get(self.db_ns(), key) {
            Ok(Some(v)) => Reply::Bulk(Some(v)),
            // 空库语义：namespace 未建或 key 不存在都返回 nil（Redis 契约）
            Ok(None) | Err(_) => Reply::Bulk(None),
        }
    }

    /// SET key value [NX|XX] [GET] [EX s|PX ms|EXAT ts|PXAT ts|KEEPTTL]
    /// （Redis 6.0+ 全选项；A.20）。裸 SET（arity=3）走原路径语义（攒批兼容）。
    /// NX/XX 互斥、KEEPTTL 与过期参数互斥（Redis："ERR syntax error"）；
    /// GET 返回旧值（旧值非 string → WRONGTYPE，Redis 同款）。
    fn cmd_set(&self, rest: &[Vec<u8>]) -> Reply {
        use crate::commands_ext as ext;
        if rest.len() < 2 {
            return Reply::err("wrong number of arguments for 'set'");
        }
        let key = &rest[0];
        let value = &rest[1];
        let mut nx = false;
        let mut xx = false;
        let mut get = false;
        let mut keepttl = false;
        let mut expire_ms: Option<u64> = None; // 相对（EX/PX）
        let mut expire_at_ms: Option<u64> = None; // 绝对（EXAT/PXAT）
        let mut i = 2;
        while i < rest.len() {
            let arg = rest[i].to_ascii_lowercase();
            match arg.as_slice() {
                b"nx" => nx = true,
                b"xx" => xx = true,
                b"get" => get = true,
                b"keepttl" => keepttl = true,
                b"ex" | b"px" | b"exat" | b"pxat" => {
                    let Some(v) = rest.get(i + 1) else {
                        return Reply::err("syntax error");
                    };
                    let Ok(n) = String::from_utf8_lossy(v).parse::<u64>() else {
                        return Reply::err("value is not an integer or out of range");
                    };
                    match arg.as_slice() {
                        b"ex" => expire_ms = Some(n.saturating_mul(1000)),
                        b"px" => expire_ms = Some(n),
                        b"exat" => expire_at_ms = Some(n.saturating_mul(1000)),
                        _ => expire_at_ms = Some(n),
                    }
                    i += 1;
                }
                _ => return Reply::err("syntax error"),
            }
            i += 1;
        }
        if nx && xx {
            return Reply::err("syntax error");
        }
        if keepttl && (expire_ms.is_some() || expire_at_ms.is_some()) {
            return Reply::err("syntax error");
        }
        // 过期检查先于 NX/XX 判定（已过期 key 视作不存在）
        ext::expire_if_due_indexed(self, key);
        let exists = ext::key_exists(self, key);
        // GET 选项：取旧值（旧值只存在于结构键 → WRONGTYPE）
        let old = if get {
            let string_old = self.engine.get(self.db_ns(), key).ok().flatten();
            if string_old.is_none() && exists {
                return Reply::Error(
                    "WRONGTYPE Operation against a key holding the wrong kind of value".into(),
                );
            }
            string_old
        } else {
            None
        };
        if (nx && exists) || (xx && !exists) {
            return if get { Reply::Bulk(old) } else { Reply::Bulk(None) };
        }
        if let Err(e) = self.ensure_ns() {
            return Reply::err(e);
        }
        if let Err(e) = self.engine.insert(self.db_ns(), key, value) {
            return Reply::err(format!("set failed: {e:?}"));
        }
        // TTL 写入：显式过期 > KEEPTTL（保留）> 默认清 TTL
        if let Some(ms) = expire_ms {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let _ = ext::ttl_set(self, key, now.saturating_add(ms));
        } else if let Some(at) = expire_at_ms {
            let _ = ext::ttl_set(self, key, at);
        } else if !keepttl {
            ext::ttl_drop(self, key);
        }
        if get {
            Reply::Bulk(old)
        } else {
            Reply::ok()
        }
    }

    fn cmd_del(&self, rest: &[Vec<u8>]) -> Reply {
        if rest.is_empty() {
            return Reply::err("wrong number of arguments for 'del'");
        }
        let mut deleted: i64 = 0;
        for key in rest {
            match self.engine.remove(self.db_ns(), key) {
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
            // 主键（string）或 4 类结构键（TAG_HASH/LIST/SET/ZSET）任一存在即计数
            let mut present = self
                .engine
                .get(self.db_ns(), key)
                .map(|v| v.is_some())
                .unwrap_or(false);
            if !present {
                let _io = crate::structures::StructureIo::new(&self.engine, self.db_ns());
                present = _io.exists(crate::structures::TAG_HASH, key)
                    || _io.exists(crate::structures::TAG_LIST, key)
                    || _io.exists(crate::structures::TAG_SET, key)
                    || _io.exists(crate::structures::TAG_ZSET, key)
                    || _io.exists(crate::structures::TAG_STREAM, key);
            }
            if present {
                count += 1;
            }
        }
        Reply::Integer(count)
    }

    fn cmd_dbsize(&self) -> Reply {
        match self.engine.record_count(self.db_ns()) {
            Ok(n) => Reply::Integer(n as i64),
            Err(_) => Reply::Integer(0), // namespace 不存在视作空库
        }
    }

    fn cmd_keys(&self) -> Reply {
        match self.engine.iter(self.db_ns()) {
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
        let keys = match self.engine.iter(self.db_ns()) {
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

    /// KEYS pattern 返回匹配 key（iter 顺序不保证插入序——shard 并发写序，集合比较）
    #[test]
    fn keys_lists() {
        let h = handler();
        h.dispatch(&cmd(&["SET", "k1", "v"]));
        h.dispatch(&cmd(&["SET", "k2", "v"]));
        // plan43 修复（2026-09-21）：KEYS 需要 pattern 参数（Redis 兼容），* = 全量
        let r = h.dispatch(&cmd(&["KEYS", "*"])).encode();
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
        // 第一页 3 键；plan43 修复（2026-09-21）：未扫完时游标非 0（旧实现
        // 恒返 0，超 COUNT 的键永远扫不到）。键数 5 > COUNT 3 → 游标 = "3"
        assert_eq!(&r[..15], b"*2\r\n$1\r\n3\r\n*3\r\n");
        assert_eq!(r.len(), 15 + 3 * 8);
        // 第二页从游标 3 继续扫完，游标归 0
        let r2 = h.dispatch(&cmd(&["SCAN", "3", "COUNT", "3"])).encode();
        assert_eq!(&r2[..15], b"*2\r\n$1\r\n0\r\n*2\r\n");
        assert_eq!(r2.len(), 15 + 2 * 8);
    }

    /// SELECT：0-15 过（A.19 16 库映射），16 拒，非数字拒（消息与真 Redis 对齐）
    #[test]
    fn select_semantics() {
        let h = handler();
        assert_eq!(h.dispatch(&cmd(&["SELECT", "0"])).encode(), b"+OK\r\n");
        assert_eq!(h.dispatch(&cmd(&["SELECT", "15"])).encode(), b"+OK\r\n");
        assert_eq!(
            h.dispatch(&cmd(&["SELECT", "16"])).encode(),
            b"-ERR DB index is out of range\r\n"
        );
        assert_eq!(
            h.dispatch(&cmd(&["SELECT", "-1"])).encode(),
            b"-ERR DB index is out of range\r\n"
        );
        assert_eq!(
            h.dispatch(&cmd(&["SELECT", "abc"])).encode(),
            b"-ERR value is not an integer or out of range\r\n"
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

    /// FLUSHALL：A.20 起实现（清空全部 16 库），更新 P1"禁用"契约
    #[test]
    fn flush_disabled() {
        let h = handler();
        h.dispatch(&cmd(&["SET", "k", "v"]));
        assert_eq!(h.dispatch(&cmd(&["FLUSHALL"])).encode(), b"+OK\r\n");
        assert_eq!(h.dispatch(&cmd(&["DBSIZE"])).encode(), b":0\r\n");
    }

    /// 命令名大小写不敏感（Redis 契约）
    #[test]
    fn case_insensitive() {
        let h = handler();
        assert_eq!(h.dispatch(&cmd(&["pInG"])).encode(), b"+PONG\r\n");
    }
}
