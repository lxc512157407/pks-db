//! pks-resp — RESP2 协议面（Redis 生态接入，plan42 附录 A / plan43）
//!
//! # 定位：生态接入，不是新存储引擎
//!
//! 与 pks-pgwire 同构：把 PKS-DB 现有内存 KV 内核（`PksEngine`，ephemeral
//! backend，plan42）暴露成 Redis 客户端能说的语言。RESP2 是文本行协议，
//! 编解码手写（~200 行）优于引入协议 crate——协议面全部可控。
//!
//! # 命令面（P1 + 扩展）
//!
//! - ✅ 基础：PING/ECHO/GET/SET/DEL/EXISTS/DBSIZE/KEYS/SCAN/SELECT 0/QUIT/COMMAND
//! - ✅ 字符串扩展：INCR/DECR/INCRBY/DECRBY/APPEND/STRLEN/MSET/MGET/GETSET/TYPE/FLUSHDB
//! - ✅ Hash：HSET/HGET/HDEL/HGETALL/HLEN/HKEYS/HVALS/HEXISTS/HINCRBY
//! - ✅ List：LPUSH/RPUSH/LPOP/RPOP/LRANGE/LLEN/LINDEX/LTRIM
//! - ✅ Set：SADD/SREM/SMEMBERS/SISMEMBER/SCARD
//! - ✅ ZSet：ZADD/ZRANGE/ZREVRANGE/ZSCORE/ZCARD/ZREM
//! - ✅ TTL：EXPIRE/PEXPIRE/TTL/PTTL/PERSIST/SETEX/PSETEX（惰性过期）
//! - ❌ RESP3 / cluster / 事务（MULTI/EXEC）/ PubSub：后续
//!
//! # 挂载形态
//!
//! P1 冒烟：`RespServer::serve_ephemeral(addr)`——独立内存实例。
//! P2：接入 root server 装配（与 HTTP/DSQP/pgwire 同级入口）。
//!
//! # 单库映射
//!
//! Redis 客户端默认 SELECT 0。P1 固定 namespace `"resp"`；db index →
//! namespace 映射（SELECT 0-15 → resp_0..15）留 P2。

pub mod codec;
pub mod handlers;
pub mod serve;
pub(crate) mod structures;
pub(crate) mod commands_ext;
#[cfg(test)]
mod commands_ext_tests;

pub use handlers::RespHandler;
pub use serve::{RespConfig, RespServer};
