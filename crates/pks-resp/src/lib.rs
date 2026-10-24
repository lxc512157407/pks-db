//! pks-resp — RESP2 协议面（Redis 生态接入，plan42 附录 A / plan43）
//!
//! # 定位：生态接入，不是新存储引擎
//!
//! 与 pks-pgwire 同构：把 PKS-DB 现有内存 KV 内核（`PksEngine`，ephemeral
//! backend，plan42）暴露成 Redis 客户端能说的语言。RESP2 是文本行协议，
//! 编解码手写（~200 行）优于引入协议 crate——协议面全部可控。
//!
//! # 命令面（plan43 A.1-A.20 基线 + BATCH-129~132 解锁 + BATCH-138 Streams，145 命令（dispatch 141 unique + 原生 4，COMMAND COUNT 同值）；差分对拍真 Redis 8.10.2）
//!
//! 完整清单以 dispatch 表为准（commands_ext.rs `dispatch` + handlers.rs
//! 原生分支，文档不逐条罗列防漂移）。分族概览：
//! - ✅ 基础：PING/ECHO/GET/SET(全选项 NX·XX·GET·EX·PX·EXAT·PXAT·
//!   KEEPTTL)/DEL/EXISTS/DBSIZE/KEYS/SCAN/SELECT 0-15/QUIT/COMMAND COUNT
//! - ✅ 字符串：INCR 族/APPEND/STRLEN/MSET/MGET/GETSET/SETNX/MSETNX/
//!   GETRANGE/SETRANGE/SUBSTR/GETDEL/INCRBYFLOAT/TYPE
//! - ✅ Hash：HSET/HMSET/HGET/HDEL/HGETALL/HLEN/HSTRLEN/HMGET/HSETNX/
//!   HINCRBY/HINCRBYFLOAT/HKEYS/HVALS/HEXISTS/HSCAN
//! - ✅ List：LPUSH/RPUSH/LPUSHX/RPUSHX/LPOP/RPOP(count)/LRANGE/LLEN/
//!   LINDEX/LTRIM/LSET/LINSERT/LREM/RPOPLPUSH/LMOVE
//! - ✅ Set：SADD/SREM/SMEMBERS/SISMEMBER/SMISMEMBER/SCARD/SMOVE/
//!   SRANDMEMBER/SPOP/SINTER/SUNION/SDIFF/三个 *STORE/SSCAN
//! - ✅ ZSet：ZADD/ZRANGE/ZREVRANGE/ZRANGEBYSCORE 族/ZSCORE/ZMSCORE/
//!   ZCARD/ZREM/ZINCRBY/ZRANK/ZREVRANK/ZCOUNT/ZPOPMIN/ZPOPMAX/
//!   ZREMRANGEBYRANK/BYSCORE/ZSCAN
//! - ✅ TTL：EXPIRE/PEXPIRE/TTL/PTTL/PERSIST/SETEX/PSETEX/EXPIRETIME 族
//! - ✅ 键管理：RENAME/RENAMENX/COPY(DB+REPLACE)/MOVE/RANDOMKEY/
//!   UNLINK/TOUCH/FLUSHDB/FLUSHALL
//! - ✅ 事务桥接：MULTI/EXEC/DISCARD + WATCH/UNWATCH 乐观 CAS（BATCH-132：
//!   key 版本戳 + EXEC 前校验，变化 ⇒ null array；check-then-act 窗口见 watch.rs）
//! - ✅ Pub/Sub 桥接：SUBSCRIBE/UNSUBSCRIBE/PSUBSCRIBE/PUNSUBSCRIBE/
//!   PUBLISH/PUBSUB(NUMSUB/CHANNELS/PATTERNS)
//! - ✅ 认证桥接：AUTH（PKS_RESP_AUTH 装配，requirepass 语义）
//! - ✅ Server：INFO(诚实子集，含 memory 段：used_memory/maxmemory/evicted_keys)/
//!   CONFIG(GET 真值 + SET maxmemory·maxmemory-policy 真实生效，其余参数报
//!   未知选项)/TIME/CLIENT SETNAME·GETNAME·ID/SHUTDOWN
//! - ✅ 协议协商：HELLO 2/3（RESP3 专属帧 + RESP2 官方降级）
//! - ✅ 内存上限：maxmemory + maxmemory-policy 八种取值；写命令超限按策略
//!   整 key 淘汰，noeviction/无可淘汰 → `-OOM`（BATCH-108；LRU/LFU 为真实
//!   per-key 访问统计，BATCH-126，详见 commands_ext/memory.rs）
//! - ✅ BITMAP：SETBIT/GETBIT/BITCOUNT/BITPOS/BITOP（BATCH-129，string 位视图）
//! - ✅ HyperLogLog：PFADD/PFCOUNT/PFMERGE（BATCH-130，稠密 16384×6bit，
//!   MurmurHash64A 同 Redis；无稀疏编码）
//! - ✅ 阻塞弹出：BLPOP/BRPOP（BATCH-131，Notify 等待注册表 + serve 异步拦截；
//!   多等待者唤醒顺序不保证 FIFO）
//! - ✅ Streams：XADD/XLEN/XRANGE/XREVRANGE/XREAD(含 BLOCK)/XDEL/XTRIM
//!   （BATCH-138 / plan70 Phase A，TAG_STREAM=0x06 复用 shard 分片面；
//!   XDEL/XTRIM 全量重写非节点级删除；MAXLEN/MINID 的 `~` 恒精确）
//! - ✅ 消费者组：XGROUP CREATE(DESTROY)/XREADGROUP(含 BLOCK)/XACK/XPENDING
//!   （BATCH-139 / plan70 Phase A+，TAG_SGROUP=0x07 组元数据整键面；
//!   `>` 游标+PEL+deliveries+投递时刻；显式 id 精确匹配重投；XCLAIM 不在本批）
//!
//! - ❌ 明确不做：cluster / Lua（桥接定位，见 plan43 A.16 映射表；plan70
//!   Phase B/C 立项未开工）
//!
//! # 挂载形态
//!
//! P1 冒烟：`RespServer::serve_ephemeral(addr)`——独立内存实例。
//! P2：接入 root server 装配（与 HTTP/DSQP/pgwire 同级入口）。
//!
//! # 多库映射（A.19）
//!
//! SELECT 0-15 → `DB_NS` 静态表：db0 = `"resp"`（兼容存量），db1-15 =
//! `"resp/dbN"`；TTL 内存索引按 db 分桶（引擎内 TAG_TTL 真身天然 per-db）。

pub mod codec;
pub mod handlers;
pub mod serve;
// BATCH-131：LIST 阻塞弹出（BLPOP/BRPOP）等待/唤醒注册表
pub(crate) mod blocking;
// BATCH-132：WATCH/MULTI-EXEC 乐观 CAS 的全局 key 版本表
pub(crate) mod watch;
// plan47 W3：example（bigobj_flat_bench）消费 StructureIo 做大对象验证。
// doc(hidden) 非稳定 API——内部键构造仍 crate 私有。
#[doc(hidden)]
pub mod structures;
pub(crate) mod commands_ext;
#[cfg(test)]
mod commands_ext_tests;

pub use handlers::RespHandler;
pub use serve::{RespConfig, RespServer};

/// 解析 Redis 风格内存大小（`1024` / `100kb` / `100mb` / `1gb`，1024 进制）——
/// 启动配置（`PKS_RESP_MAXMEMORY`）与 `CONFIG SET maxmemory` 同一口径。
pub fn parse_maxmemory(s: &str) -> Option<u64> {
    commands_ext::parse_memory_arg(s)
}
