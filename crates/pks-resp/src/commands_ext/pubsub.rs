use super::*;
/// 连接 ID 序列：SubToken 借此归属连接（UnboundedSender 无 PartialEq，
/// 不能直接当身份用）
pub(crate) static PUBSUB_CONN_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// 本连接 Pub/Sub 状态（连接私有，clone_shallow 时 fresh——serve.rs）。
/// sender 随 token 注册进 PubSubManager 订阅索引，连接断开时按 conn_id
/// 剪除死订阅；receiver 由 connection_loop 每轮批后 drain（try_recv 需
/// &mut，Mutex 包装以适配 &self 分发路径）。
pub(crate) struct PubSubState {
    /// 连接唯一 ID（订阅归属标识）
    pub id: u64,
    /// 订阅 token（channel + pattern 合一，unsubscribe 无参时全退订用）
    pub subs: parking_lot::Mutex<Vec<SubToken>>,
    /// 唯一发送端：PUBLISH 时把消息投进各订阅连接的 sender
    pub sender: tokio::sync::mpsc::UnboundedSender<Reply>,
    /// 本连接消息接收端（channel 消息 + pattern pmessage 统一入队）
    pub receiver:
        parking_lot::Mutex<tokio::sync::mpsc::UnboundedReceiver<Reply>>,
}

impl Default for PubSubState {
    fn default() -> Self {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        Self {
            id: PUBSUB_CONN_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            subs: parking_lot::Mutex::new(Vec::new()),
            sender,
            receiver: parking_lot::Mutex::new(receiver),
        }
    }
}

impl PubSubState {
    pub fn new() -> Self {
        Self::default()
    }

    /// 有活跃订阅（channel 或 pattern 任一）即订阅态
    pub fn is_subscribed(&self) -> bool {
        !self.subs.lock().is_empty()
    }
}

/// 订阅态白名单（Redis 8.10.2 实测对齐）：仅订阅家族 + PING/QUIT 可执行；
/// PUBSUB 在订阅态**也被拒**（实测）。RESET 未实现（不在命令面，消息提及
/// 属措辞对齐）。
pub(crate) const PUBSUB_MODE_OK: [&str; 6] = [
    "subscribe",
    "unsubscribe",
    "psubscribe",
    "punsubscribe",
    "ping",
    "quit",
];

/// 订阅态拦截（A.17）。由 handlers.rs dispatch 在 multi_intercept **之前**
/// 调用——SET/GET 等原生分支命令在订阅态也必须拦。
/// 订阅类命令在 MULTI 内**不入此拦截**（真 Redis 实测：MULTI 内 SUBSCRIBE
/// 返 +QUEUED，EXEC 时执行）——放行交给 multi_intercept 入队。
/// 返回 Some(reply) = 直接回给客户端；None = 放行。
pub fn pubsub_intercept(
    h: &crate::handlers::RespHandler,
    name: &str,
    rest: &[Vec<u8>],
) -> Option<Reply> {
    // 订阅态白名单外拒绝（消息与 Redis 8.10.2 逐字对齐）；
    // EXEC 排水中不拦（真 Redis：同批排队命令在 EXEC 中照常执行）
    let exec_draining = h.multi.executing.load(std::sync::atomic::Ordering::Acquire);
    if h.pubsub.is_subscribed() && !exec_draining && !PUBSUB_MODE_OK.contains(&name) {
        // 容器命令名渲染对齐：真 Redis 报 'pubsub|channels'（父|子，小写）
        let display = if name == "pubsub" {
            match rest.first() {
                Some(sub) => format!(
                    "pubsub|{}",
                    String::from_utf8_lossy(sub).to_lowercase()
                ),
                None => name.to_string(),
            }
        } else {
            name.to_string()
        };
        return Some(Reply::Error(format!(
            "ERR Can't execute '{display}': only (P|S)SUBSCRIBE / (P|S)UNSUBSCRIBE / PING / QUIT / RESET are allowed in this context"
        )));
    }
    None
}

/// 单条订阅（token）：记录类型 + 名字 + 归属连接 + 发送端。
#[derive(Clone)]
pub(crate) struct SubToken {
    pub name: Vec<u8>,
    /// true = PSUBSCRIBE pattern 订阅；false = SUBSCRIBE channel 订阅
    pub pattern: bool,
    /// 归属连接 ID（退订/清理按它对账）
    pub conn_id: u64,
    pub sender: tokio::sync::mpsc::UnboundedSender<Reply>,
}

/// 全局 Pub/Sub 管理器（进程级，所有连接共享一个 Arc）。
/// 索引结构：channel 名 → 订阅 token 列表 / pattern → 订阅 token 列表。
/// parking_lot RwLock：订阅/发布频率低于读写数据路径，锁竞争可忽略。
pub struct PubSubManager {
    channels: parking_lot::RwLock<std::collections::HashMap<Vec<u8>, Vec<SubToken>>>,
    patterns: parking_lot::RwLock<std::collections::HashMap<Vec<u8>, Vec<SubToken>>>,
}

impl Default for PubSubManager {
    fn default() -> Self {
        Self {
            channels: parking_lot::RwLock::new(std::collections::HashMap::new()),
            patterns: parking_lot::RwLock::new(std::collections::HashMap::new()),
        }
    }
}

impl PubSubManager {
    pub fn new() -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self::default())
    }

    /// 订阅 channel。返回订阅后该 channel 的订阅 token 数。
    pub(crate) fn subscribe(&self, name: Vec<u8>, token: SubToken) -> usize {
        let mut ch = self.channels.write();
        let list = ch.entry(name).or_default();
        list.push(token);
        list.len()
    }

    /// 订阅 pattern。同 subscribe。
    pub(crate) fn psubscribe(&self, pattern: Vec<u8>, token: SubToken) -> usize {
        let mut pat = self.patterns.write();
        let list = pat.entry(pattern).or_default();
        list.push(token);
        list.len()
    }

    /// 退订 channel（按连接 ID 对账）。返回该 channel 剩余订阅数（0 = 已无订阅者）。
    pub fn unsubscribe(&self, name: &[u8], conn_id: u64) -> usize {
        let mut ch = self.channels.write();
        let remaining = match ch.get_mut(name) {
            Some(tokens) => {
                tokens.retain(|t| t.conn_id != conn_id);
                tokens.len()
            }
            None => 0,
        };
        if remaining == 0 {
            ch.remove(name);
        }
        remaining
    }

    /// 退订 pattern（按连接 ID 对账）。
    pub fn punsubscribe(&self, pattern: &[u8], conn_id: u64) -> usize {
        let mut pat = self.patterns.write();
        let remaining = match pat.get_mut(pattern) {
            Some(tokens) => {
                tokens.retain(|t| t.conn_id != conn_id);
                tokens.len()
            }
            None => 0,
        };
        if remaining == 0 {
            pat.remove(pattern);
        }
        remaining
    }

    /// 发布消息到 channel：精确 channel 订阅 + pattern 匹配订阅统一投递。
    /// 返回值 = 收到消息的**连接数**（Redis PUBLISH 语义；同连接重复订阅
    /// 只投一份、计一）。帧型：channel 订阅 → `message` 3 元组；
    /// pattern 订阅 → `pmessage` 4 元组（pattern, channel, payload）。
    /// 同连接同时命中 channel + pattern 时两帧各收一份（Redis 同款）。
    /// `exclude_conn`：EXEC 排水期排除执行连接自身（真 Redis 8.10.2 实测
    /// 2026-09-21：MULTI,SUBSCRIBE,PUBLISH,EXEC 中 PUBLISH 返 :0——EXEC 中
    /// 的连接不同步接收推送，排队消息执行完再进推送缓冲）。
    pub fn publish(&self, channel: &[u8], message: &[u8], exclude_conn: Option<u64>) -> usize {
        let mut targets: Vec<SubToken> = Vec::new();
        {
            let ch = self.channels.read();
            if let Some(tokens) = ch.get(channel) {
                targets.extend(tokens.iter().cloned());
            }
        }
        {
            let pat = self.patterns.read();
            for (p, tokens) in pat.iter() {
                if glob_match(p, channel) {
                    targets.extend(tokens.iter().cloned());
                }
            }
        }
        let mut delivered: std::collections::HashSet<u64> = std::collections::HashSet::new();
        for token in &targets {
            if Some(token.conn_id) == exclude_conn {
                continue;
            }
            let msg = if token.pattern {
                Reply::Array(vec![
                    Reply::Bulk(Some(b"pmessage".to_vec())),
                    Reply::Bulk(Some(token.name.clone())),
                    Reply::Bulk(Some(channel.to_vec())),
                    Reply::Bulk(Some(message.to_vec())),
                ])
            } else {
                Reply::Array(vec![
                    Reply::Bulk(Some(b"message".to_vec())),
                    Reply::Bulk(Some(channel.to_vec())),
                    Reply::Bulk(Some(message.to_vec())),
                ])
            };
            if token.sender.send(msg).is_ok() {
                delivered.insert(token.conn_id);
            }
        }
        delivered.len()
    }

    /// PUBSUB NUMSUB [channel ...]
    pub fn numsub(&self, channels: &[Vec<u8>]) -> Vec<(Vec<u8>, usize)> {
        let ch = self.channels.read();
        channels
            .iter()
            .map(|c| (c.clone(), ch.get(c).map_or(0, Vec::len)))
            .collect()
    }

    /// PUBSUB CHANNELS [pattern]
    pub fn active_channels(&self, pattern: Option<&[u8]>) -> Vec<Vec<u8>> {
        let ch = self.channels.read();
        let mut names: Vec<Vec<u8>> = ch.keys().cloned().collect();
        if let Some(p) = pattern {
            names.retain(|k| glob_match(p, k));
        }
        names.sort();
        names
    }

    /// PUBSUB PATTERNS：活跃 pattern 名列表（按 Redis 8.x 语义返回 pattern 名）。
    pub fn active_patterns(&self) -> Vec<Vec<u8>> {
        let mut names: Vec<Vec<u8>> = self.patterns.read().keys().cloned().collect();
        names.sort();
        names
    }

    /// 连接断开清理：按连接 ID 剪除所有死订阅（channel + pattern）。
    pub fn cleanup_conn(&self, conn_id: u64) {
        {
            let mut ch = self.channels.write();
            for tokens in ch.values_mut() {
                tokens.retain(|t| t.conn_id != conn_id);
            }
            ch.retain(|_, v| !v.is_empty());
        }
        {
            let mut pat = self.patterns.write();
            for tokens in pat.values_mut() {
                tokens.retain(|t| t.conn_id != conn_id);
            }
            pat.retain(|_, v| !v.is_empty());
        }
    }
}

/// SUBSCRIBE channel [channel ...]：逐个注册 + 每个返一条 subscribe 确认数组。
/// 订阅态下仅允许订阅类命令（见 dispatch 的 SUBSCRIBE_MODE_OK 白名单）。
pub(crate) fn cmd_subscribe(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    if rest.is_empty() {
        return Reply::err("wrong number of arguments for 'subscribe'");
    }
    let mut out = Vec::with_capacity(rest.len());
    {
        let mut subs = h.pubsub.subs.lock();
        for channel in rest {
            // 重复订阅同 channel：manager 只注册一份（投递不重复），本地
            // subs 照记（nsubscriptions 计数随调用 +1，Redis 语义）
            let already = subs.iter().any(|t| !t.pattern && t.name == *channel);
            if !already {
                let token = SubToken {
                    name: channel.clone(),
                    pattern: false,
                    conn_id: h.pubsub.id,
                    sender: h.pubsub.sender.clone(),
                };
                let _n = h.pubsub_manager.subscribe(channel.clone(), token.clone());
                subs.push(token);
            }
            out.push(Reply::Array(vec![
                Reply::Bulk(Some(b"subscribe".to_vec())),
                Reply::Bulk(Some(channel.clone())),
                // nsubscriptions = 本连接订阅总数（Redis 语义）
                Reply::Integer(subs.len() as i64),
            ]));
        }
    }
    finish_sub_replies(out)
}

/// UNSUBSCRIBE [channel ...]：无参 = 退订全部 channel 订阅（pattern 不动）。
pub(crate) fn cmd_unsubscribe(h: &crate::handlers::RespHandler, rest: &[Vec<u8>]) -> Reply {
    let targets: Vec<Vec<u8>> = if rest.is_empty() {
        h.pubsub
            .subs
            .lock()
            .iter()
            .filter(|t| !t.pattern)
            .map(|t| t.name.clone())
            .collect()
    } else {
        rest.to_vec()
    };
    let mut out = Vec::with_capacity(targets.len());
    {
        let mut subs = h.pubsub.subs.lock();
        for channel in &targets {
            let remaining = h.pubsub_manager.unsubscribe(channel, h.pubsub.id);
            // 本连接所有该 channel 的非 pattern 订阅 token 一并移除
            subs.retain(|t| t.pattern || t.name != *channel);
            out.push(Reply::Array(vec![
                Reply::Bulk(Some(b"unsubscribe".to_vec())),
                Reply::Bulk(Some(channel.clone())),
                Reply::Integer(remaining as i64),
            ]));
        }
    }
    finish_sub_replies(out)
}

/// 订阅类命令收尾：单目标直接返回确认帧（Redis 帧型：确认是**顶层**回复，
/// dispatch 单 Reply 约束下单目标场景保持同形）；多目标包一层 Array
///（诚实降级：Redis 发 N 条顶层回复，桥接发 1 条嵌套数组，语义等价）。
pub(crate) fn finish_sub_replies(out: Vec<Reply>) -> Reply {
    if out.len() == 1 {
        return out.into_iter().next().unwrap_or_else(Reply::ok);
    }
    Reply::Array(out)
}
