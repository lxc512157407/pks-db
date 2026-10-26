//! RESP 扩展命令：Hash / List / Set / ZSet / TTL / 字符串扩展。
//!
//! 与 handlers.rs 分离原因：
//! - handlers.rs 是同事活跃 WIP 域，冲突频繁
//! - 新命令全部放这里，handlers.rs 只做一处最小转发（dispatch）
//!
//! TTL 设计：
//! - 惰性过期：每次 GET/DEL 前查 TTL 键，过期则删除 string 键 + TTL 键 + 全部结构键
//! - 内部键过滤：KEYS/SCAN 返回前过滤掉 0x01-0x05 前缀的内部键

use pks_bitcask::bitcask::engine::PksEngine;

use crate::codec::{Command, Reply};
use crate::structures as stru;

// ============ 入口：从 handlers 转发 ============

/// MULTI/EXEC 连接级状态（plan43 A.16 桥接）。
/// Redis 事务本质 = "命令入队 + EXEC 原子顺序执行 + 无回滚"——与本引擎的
/// 顺序应用模型天然匹配，桥接而非模仿。
/// 非 Arc：每连接独立事务态，clone_shallow 时 fresh（见 serve.rs）。
/// Mutex 包装：tokio::spawn 要求 future Send（handler 随连接 task move），
/// parking_lot 无竞争锁 ~20ns，MULTI 外的命令仅 is_some() 判定一次。
#[derive(Default)]
pub(crate) struct MultiState {
    /// Some(queue) = MULTI 态（已开启事务）；None = 非事务态
    pub queue: parking_lot::Mutex<Option<Vec<crate::codec::Command>>>,
    /// EXEC 排水中标记（A.17）：EXEC 内逐条 dispatch 不做订阅态拦截——
    /// 真 Redis 实测（2026-09-21，8.10.2）：MULTI,SUBSCRIBE,PUBLISH,EXEC
    /// 中 PUBLISH 照常执行（EXEC 中途进入订阅态不影响同批排队命令）
    pub executing: std::sync::atomic::AtomicBool,
    /// BATCH-132：WATCH 快照（连接私有）——key → (版本, flush 代数)。
    /// `EXEC` 前逐个比对，任一变化 ⇒ 放弃事务并回 null array。
    pub watched: parking_lot::Mutex<std::collections::HashMap<(u8, Vec<u8>), (u64, u64)>>,
}

/// MULTI 态下仍直接执行的控制命令（Redis 协议规定）
const MULTI_CTRL: [&str; 6] = ["multi", "exec", "discard", "watch", "unwatch", "quit"];

/// 流水线 SET 攒批上限。必须低于引擎 insert_many 的字段索引 bulk 阈值
///（pks-bitcask engine/insert.rs FIDX_BULK_THRESHOLD = 2048）——保证攒批
/// 路径与单条路径的字段索引维护语义完全一致，不触发跳索引的 dirty 模式。
const SET_BATCH_MAX: usize = 256;

/// 合法 arity 的 SET（args = ["SET", key, value]）。arity 错误的 SET 不入批，
/// 走单发路径拿到与逐条语义一致的参数错误。
fn is_bare_set(cmd: &Command) -> bool {
    cmd.args.len() == 3 && cmd.args[0].as_slice().eq_ignore_ascii_case(b"set")
}

/// 批分发入口（流水线模式）：连续合法 SET 攒成一次 insert_many（region
/// append / 主键索引 / live_keys / 字段索引各一次批量化），其余命令单发。
/// 批失败整批回退逐条 insert——SET 覆盖语义下重放幂等，保住"每条独立成败"。
impl crate::handlers::RespHandler {
    /// TTL 索引重建（A.10，serve 启动时调用）：全量扫描引擎内 TAG_TTL 键
    /// 回填 ttl_index + ttl_any。持久化模式重启后内存索引丢失但引擎真身
    /// 仍在——不重建则 EXPIRE 过的 key 永不过期（语义静默丢失）。
    /// 已过期的 key 不入索引（首次访问走引擎真身删除——保持惰性语义，
    /// 启动不做全库删除风暴）。
    /// A.19：遍历全部 16 库（ns 不存在即空，免建），索引按 db 分桶。
    pub fn rebuild_ttl_index(&self) {
        let mut count = 0usize;
        for (db, ns) in crate::handlers::DB_NS.iter().enumerate() {
            let Ok(pairs) = self.engine.iter(ns) else {
                continue;
            };
            let mut idx = self.ttl_index.write();
            for (k, v) in pairs {
                // TAG_TTL 键 = 0x05 前缀 + user_key；值 = 8 字节 BE deadline。
                // 已过期的也入索引（实测教训 2026-09-21：丢弃过期键会让
                // ttl_any=false，重启后冷 key 永不过期）——实际删除由惰性
                // 路径/sweep 分担（MAX_PER_SWEEP=512/轮），启动不做删除风暴。
                if k.first() == Some(&stru::TAG_TTL) && v.len() == 8 {
                    let deadline = u64::from_be_bytes(v.try_into().unwrap());
                    idx.entry(db as u8).or_default().insert(k[1..].to_vec(), deadline);
                    count += 1;
                }
            }
        }
        if count > 0 {
            self.ttl_any.store(true, std::sync::atomic::Ordering::Release);
            tracing::info!(count, "TTL index rebuilt from persistent engine");
        }
    }

    pub fn dispatch_chunk(&self, mut cmds: Vec<Command>, out: &mut Vec<Reply>) {
        // 认证态禁攒批（A.18）：SET 攒批路径绕过 dispatch 顶部 NOAUTH 拦截
        if self.auth_token.is_some()
            && !self.authenticated.load(std::sync::atomic::Ordering::Acquire)
        {
            for c in cmds.drain(..) {
                out.push(self.dispatch(&c));
            }
            return;
        }
        // MULTI 态禁攒批（A.16）：SET 攒批路径绕过 dispatch 的入队拦截，
        // 会把事务内 SET 直接落库——正确性优先于吞吐，全走 dispatch。
        // 订阅态同（A.17）：SET 攒批绕过订阅态白名单拦截。
        if self.multi.queue.lock().is_some() || self.pubsub.is_subscribed() {
            for c in cmds.drain(..) {
                out.push(self.dispatch(&c));
            }
            self.drain_pubsub(out);
            return;
        }
        if cmds.len() == 1 {
            out.push(self.dispatch(&cmds[0]));
            self.drain_pubsub(out);
            return;
        }
        let mut i = 0;
        while i < cmds.len() {
            if is_bare_set(&cmds[i]) {
                let mut j = i + 1;
                while j < cmds.len() && j - i < SET_BATCH_MAX && is_bare_set(&cmds[j]) {
                    j += 1;
                }
                self.cmd_set_batch(&mut cmds[i..j], out);
                i = j;
            } else {
                out.push(self.dispatch(&cmds[i]));
                i += 1;
            }
        }
        self.drain_pubsub(out);
    }

    /// 把本连接收到的 Pub/Sub 消息追加到本批回复尾部（A.17）。
    /// PUBLISH 由其他连接投进本连接 receiver，这里随批写出（Redis 的推送
    /// 语义：消息与命令回复共用同一连接流）。
    fn drain_pubsub(&self, out: &mut Vec<Reply>) {
        if !self.pubsub.is_subscribed() {
            return;
        }
        let mut rx = self.pubsub.receiver.lock();
        while let Ok(msg) = rx.try_recv() {
            out.push(msg);
        }
    }

    /// 连续 SET 批执行；失败回退逐条（NeedGrow 契约 = "Retry with smaller batch"）
    fn cmd_set_batch(&self, cmds: &mut [Command], out: &mut Vec<Reply>) {
        // BATCH-108：maxmemory 生效时禁攒批——攒批（insert_many）绕过
        // dispatch 的内存闸门，超限写会静默落库。退回逐条 dispatch。
        if self.mem.maxmemory() != 0 {
            for c in cmds.iter() {
                out.push(self.dispatch(c));
            }
            return;
        }
        if let Err(e) = self.ensure_ns() {
            for _ in cmds.iter() {
                out.push(Reply::err(e.clone()));
            }
            return;
        }
        let pairs: Vec<(Vec<u8>, Vec<u8>)> = cmds
            .iter_mut()
            .map(|c| {
                // is_bare_set 已保证 arity，直接拿所有权免拷贝
                let mut args = std::mem::take(&mut c.args);
                let value = args.pop().expect("bare set arity");
                let key = args.pop().expect("bare set arity");
                (key, value)
            })
            .collect();
        match self.engine.insert_many(self.db_ns(), &pairs) {
            Ok(_) => {
                for _ in &pairs {
                    out.push(Reply::ok());
                }
            }
            Err(_) => {
                for (k, v) in &pairs {
                    out.push(match self.engine.insert(self.db_ns(), k, v) {
                        Ok(_) => Reply::ok(),
                        Err(e) => Reply::err(format!("set failed: {e:?}")),
                    });
                }
            }
        }
    }
}

/// MULTI 态拦截（A.16）：非控制命令入队返 +QUEUED。由 handlers.rs dispatch
/// **最顶部**调用（原生分支命令 SET/GET/DEL 也必须拦——它们不经过本模块
/// 的 dispatch fallback）。EXEC 内递归调用 dispatch 时队列已 take()，不拦。
pub fn multi_intercept(
    h: &crate::handlers::RespHandler,
    name: &str,
    rest: &[Vec<u8>],
) -> Option<Reply> {
    if !h.multi.queue.lock().is_some() || MULTI_CTRL.contains(&name) {
        return None;
    }
    let mut args = Vec::with_capacity(1 + rest.len());
    args.push(name.as_bytes().to_vec());
    args.extend(rest.iter().cloned());
    if let Some(q) = h.multi.queue.lock().as_mut() {
        q.push(crate::codec::Command { args });
    }
    Some(Reply::Simple("QUEUED".into()))
}


// ===== 模块拆分（2026-09-26，自原 3701 行单文件按命令族拆出）=====
// 分发与 TTL/NS 公共工具
mod dispatch;
// STRING 命令族
mod string_cmds;
// MULTI/EXEC/DISCARD 事务族
mod multi;
// Pub/Sub：状态与管理器 + 订阅族命令
mod pubsub;
mod pubsub_cmds;
// KEY 族（type/flushdb/keys/scan/dbsize）
mod key_cmds;
// HASH 命令族
mod hash_cmds;
// LIST 命令族
mod list_cmds;
// SET 命令族
mod set_cmds;
// ZSET 命令族
mod zset_cmds;
mod zset_cmds2;
// 过期/持久化/迁移命令族（expire/ttl/setex/copy/move...）
mod expire_cmds;
// BATCH-108：maxmemory 淘汰（CONFIG SET maxmemory / maxmemory-policy 执行面）
mod memory;
// SCAN 通用 + INFO/CONFIG/CLIENT 服务器族
mod scan_info;
// BATCH-129：BITMAP 命令族（SETBIT/GETBIT/BITCOUNT/BITPOS/BITOP）
mod bitmap_cmds;
// BATCH-130：HyperLogLog 命令族（PFADD/PFCOUNT/PFMERGE，稠密 16384×6bit）
mod hll_cmds;
// BATCH-138（plan70 Phase A）：Stream 命令面
mod stream_cmds;
// BATCH-139（plan70 Phase A+）：消费者组命令面
mod xgroup_cmds;
// 收敛补齐：SORT / OBJECT
mod sort_object_cmds;

pub(crate) use bitmap_cmds::*;
pub(crate) use stream_cmds::*;
pub(crate) use xgroup_cmds::*;
pub(crate) use sort_object_cmds::*;
pub(crate) use dispatch::*;
pub(crate) use expire_cmds::*;
pub(crate) use hash_cmds::*;
pub(crate) use hll_cmds::*;
pub(crate) use key_cmds::*;
pub(crate) use list_cmds::*;
pub(crate) use memory::*;
pub(crate) use multi::*;
pub(crate) use pubsub::*;
pub(crate) use pubsub_cmds::*;
pub(crate) use scan_info::*;
pub(crate) use set_cmds::*;
pub(crate) use string_cmds::*;
pub(crate) use zset_cmds::*;
pub(crate) use zset_cmds2::*;
