//! W3C Trace Context propagation — minimal traceparent parser/generator.
//!
//! 实现跨 Raft gRPC 跳的分布式追踪上下文传播，不依赖完整 opentelemetry crate，
//! 也不依赖 `rand`（`rand` 是 dev-dependency，不能用于 lib）。
//!
//! ID 生成策略：`SystemTime` 纳秒 + 进程级 `AtomicU64` 序列号（参考 `auth/session.rs`
//! 的 `SESSION_SEQ` 模式）—— 同进程内单调递增，跨进程几乎不可能碰撞（纳秒时间戳 + 序列），
//! 配合全局 trace-id 在 Raft 日志中足够定位一条跨节点链路。
//!
//! ## 格式
//! ```text
//! traceparent: 00-<trace-id:32hex>-<span-id:16hex>-<flags:2hex>
//! ```
//! 示例：`00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01`
//!
//! Spec: <https://www.w3.org/TR/trace-context/>

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

/// W3C 规范定义的 header 名。
pub const HEADER_TRACEPARENT: &str = "traceparent";

/// trace-id 长度（字节）。
const TRACE_ID_LEN: usize = 16;
/// span-id / parent-id 长度（字节）。
const SPAN_ID_LEN: usize = 8;

/// 不可用的 trace-id（全零），W3C 规范要求拒绝。
const INVALID_TRACE_ID: [u8; TRACE_ID_LEN] = [0u8; TRACE_ID_LEN];
/// 不可用的 span-id（全零）。
const INVALID_SPAN_ID: [u8; SPAN_ID_LEN] = [0u8; SPAN_ID_LEN];

/// 进程级单调递增序列号，用于填充 span-id 低 8 字节与 trace-id 高 8 字节。
///
/// 不使用 `rand`（dev-dependency 限制）——此模式与 `auth/session.rs::SESSION_SEQ` 一致，
/// 是项目内既有的唯一 ID 生成范式。
static TRACE_SEQ: AtomicU64 = AtomicU64::new(1);

/// 当前线程的活跃追踪上下文。
///
/// 通过 [`enter_trace_context`] 设置，guard drop 时自动清除。出站 RPC 时通过
/// [`current_outbound_traceparent`] 读取，生成子 traceparent。
#[derive(Clone, Copy, Debug)]
struct TraceContext {
    /// 全局唯一追踪 ID（跨整个分布式链路）。
    trace_id: [u8; TRACE_ID_LEN],
    /// 当前 span 的 ID（作为下游 RPC 的 parent-id）。
    span_id: [u8; SPAN_ID_LEN],
    /// 是否采样（bit 0 = 1 表示 sampled）。
    sampled: bool,
}

thread_local! {
    static CURRENT_TRACE: RefCell<Option<TraceContext>> = const { RefCell::new(None) };
}

/// 当前纳秒时间戳（回退到 0）。
fn now_nanos() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
}

/// 取下一个序列号。
fn next_seq() -> u64 {
    TRACE_SEQ.fetch_add(1, Ordering::Relaxed)
}

/// 解析 W3C traceparent header 字符串。
///
/// 返回 `(trace_id, parent_span_id, sampled)`；格式非法或全零 ID 返回 `None`。
pub fn parse_traceparent(header: &str) -> Option<([u8; TRACE_ID_LEN], [u8; SPAN_ID_LEN], bool)> {
    let parts: Vec<&str> = header.trim().split('-').collect();
    if parts.len() != 4 {
        return None;
    }
    // version：必须 "00"（W3C 规范：未知版本不前向兼容传播）
    if parts[0] != "00" {
        return None;
    }
    let trace_hex = parts[1];
    let span_hex = parts[2];
    let flags_hex = parts[3];

    if trace_hex.len() != TRACE_ID_LEN * 2 || span_hex.len() != SPAN_ID_LEN * 2 {
        return None;
    }
    if flags_hex.len() != 2 {
        return None;
    }

    let mut trace_id = [0u8; TRACE_ID_LEN];
    let mut span_id = [0u8; SPAN_ID_LEN];
    hex_decode_into(trace_hex, &mut trace_id)?;
    hex_decode_into(span_hex, &mut span_id)?;

    // W3C 规范：全零 ID 非法
    if trace_id == INVALID_TRACE_ID || span_id == INVALID_SPAN_ID {
        return None;
    }

    let flags = u8::from_str_radix(flags_hex, 16).ok()?;
    let sampled = (flags & 0x01) != 0;

    Some((trace_id, span_id, sampled))
}

/// 生成一个新的 span-id（非全零）：低 8 字节 = 纳秒时间戳 + 序列号混合。
///
/// 构造：高 4 字节 = `now_nanos()` 高 32 位；低 4 字节 = `next_seq()` 低 32 位。
/// 这样同一时间点的并发线程也能拿到不同 span-id（序列号递增）。
fn new_span_id() -> [u8; SPAN_ID_LEN] {
    let ts = now_nanos();
    let seq = next_seq();
    let mut id = [0u8; SPAN_ID_LEN];
    id[..4].copy_from_slice(&ts.to_be_bytes()[..4]);
    // CR-2026-09-08-P5b：seq 必须取低 32 位（be_bytes[4..]）。原实现
    // `to_be_bytes()[..4]` 取的是高 32 位——seq < 2^32 时恒为 0，span-id
    // 退化为"时间戳高 32 位 + 全零"（约 4.3 秒窗口内全部碰撞），并发/循环
    // 场景生成的 span-id 大面积重复。
    id[4..].copy_from_slice(&seq.to_be_bytes()[4..]);
    if id == INVALID_SPAN_ID {
        // 极小概率：递归再取一次（序列号递增保证下次必不同）
        return new_span_id();
    }
    id
}

/// 生成一个新的 trace-id（非全零）：
/// - 高 8 字节 = 纳秒时间戳
/// - 低 8 字节 = 序列号（确保同纳秒并发不会碰撞）
fn new_trace_id() -> [u8; TRACE_ID_LEN] {
    let ts = now_nanos();
    let seq = next_seq();
    let mut id = [0u8; TRACE_ID_LEN];
    id[..8].copy_from_slice(&ts.to_be_bytes());
    id[8..].copy_from_slice(&seq.to_be_bytes());
    if id == INVALID_TRACE_ID {
        return new_trace_id();
    }
    id
}

/// 将 traceparent 字符串序列化为 W3C 格式。
fn format_traceparent(
    trace_id: &[u8; TRACE_ID_LEN],
    span_id: &[u8; SPAN_ID_LEN],
    sampled: bool,
) -> String {
    let flags = if sampled { "01" } else { "00" };
    format!(
        "00-{}-{}-{}",
        hex_encode(trace_id),
        hex_encode(span_id),
        flags
    )
}

// ── 线程局部上下文管理 ──────────────────────────────────────────────────────

/// RAII guard：进入 span 时创建，drop 时自动恢复线程局部上下文。
///
/// 使用方式：
/// ```ignore
/// let _guard = enter_trace_context(parent_traceparent, "append_entries");
/// // 此线程内所有 outbound RPC 自动携带 traceparent
/// // guard drop 时恢复原状
/// ```
pub struct TraceGuard {
    prev: Option<TraceContext>,
}

impl Drop for TraceGuard {
    fn drop(&mut self) {
        CURRENT_TRACE.with(|c| {
            *c.borrow_mut() = self.prev.take();
        });
    }
}

/// 入站 RPC 处理：解析父 traceparent，创建新 span，设置线程局部上下文。
///
/// - `parent_header`: 入站请求的 traceparent header 值（可能为 None = 链路起点）。
/// - `span_name`: span 名称（用于 tracing 日志）。
///
/// 返回 RAII guard，drop 时自动恢复上下文。
pub fn enter_trace_context(parent_header: Option<&str>, span_name: &str) -> TraceGuard {
    let prev = CURRENT_TRACE.with(|c| c.borrow_mut().take());

    let (trace_id, parent_span_id, sampled) = match parent_header.and_then(parse_traceparent) {
        Some((tid, pid, s)) => (tid, pid, s),
        None => {
            // 链路起点：生成新 trace-id，parent 全零（root span）
            (new_trace_id(), INVALID_SPAN_ID, true)
        }
    };

    let new_span_id = new_span_id();
    let ctx = TraceContext {
        trace_id,
        span_id: new_span_id,
        sampled,
    };

    // 建立 tracing span（记录 trace/parent/span 三元组，便于日志关联）
    let _span = tracing::info_span!(
        "w3c.rpc",
        span = %span_name,
        trace_id = %hex_encode(&ctx.trace_id),
        span_id = %hex_encode(&ctx.span_id),
        parent_id = %hex_encode(&parent_span_id),
        sampled = ctx.sampled,
    );
    // 注意：_span 在此函数结束时 drop——这里只用于日志记录，不跨越 await 边界。
    // 线程局部的 TraceContext 是传播的主载体。

    CURRENT_TRACE.with(|c| {
        *c.borrow_mut() = Some(ctx);
    });

    TraceGuard { prev }
}

/// 出站 RPC 调用：读取当前线程上下文，生成下游 traceparent header。
///
/// 无活跃上下文时返回 None（不注入 header）。
pub fn current_outbound_traceparent() -> Option<String> {
    CURRENT_TRACE.with(|c| {
        c.borrow().as_ref().map(|ctx| {
            // 下游的 parent-id = 当前 span-id
            format_traceparent(&ctx.trace_id, &ctx.span_id, ctx.sampled)
        })
    })
}

/// 在新的根链路上下文中执行闭包（用于客户端入口点：SQL 执行 / HTTP API）。
///
/// 返回闭包结果。guard 在闭包结束前保持活跃。
pub fn with_root_trace<F, R>(span_name: &str, f: F) -> R
where
    F: FnOnce() -> R,
{
    let _guard = enter_trace_context(None, span_name);
    f()
}

// ── hex 工具 ──────────────────────────────────────────────────────────────

fn hex_encode(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{:02x}", b));
    }
    s
}

fn hex_decode_into(hex: &str, out: &mut [u8]) -> Option<()> {
    if hex.len() != out.len() * 2 {
        return None;
    }
    let bytes = hex.as_bytes();
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        *slot = (hi << 4) | lo;
    }
    Some(())
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

// ── 测试 ──────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_valid_traceparent() {
        let tp = "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01";
        let (trace_id, span_id, sampled) = parse_traceparent(tp).expect("合法 traceparent");
        assert_eq!(trace_id.len(), 16);
        assert_eq!(span_id.len(), 8);
        assert!(sampled, "flags=01 → sampled=true");
    }

    #[test]
    fn parse_unsampled_traceparent() {
        let tp = "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-00";
        let (_, _, sampled) = parse_traceparent(tp).expect("合法 traceparent");
        assert!(!sampled, "flags=00 → sampled=false");
    }

    #[test]
    fn reject_invalid_traceparent() {
        // 全零 trace-id
        assert!(
            parse_traceparent("00-00000000000000000000000000000000-b7ad6b7169203331-01").is_none()
        );
        // 全零 span-id
        assert!(
            parse_traceparent("00-0af7651916cd43dd8448eb211c80319c-0000000000000000-01").is_none()
        );
        // 长度错误
        assert!(parse_traceparent("00-0af7651916cd43dd8448eb211c80319c-b7ad6b716920-01").is_none());
        // 版本非 00
        assert!(
            parse_traceparent("01-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01").is_none()
        );
        // 部分数错误
        assert!(
            parse_traceparent("00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331").is_none()
        );
        // 非法 hex
        assert!(
            parse_traceparent("00-0af7651916cd43dd8448eb211c80319g-b7ad6b7169203331-01").is_none()
        );
    }

    #[test]
    fn outbound_traceparent_roundtrip() {
        // 入站 traceparent → 设置上下文 → 出站读取 → 下游再解析
        let parent_tp = "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01";
        let _guard = enter_trace_context(Some(parent_tp), "test_inbound");

        let outbound = current_outbound_traceparent().expect("应有出站 traceparent");
        let (trace_id, parent_span_id, sampled) =
            parse_traceparent(&outbound).expect("出站 traceparent 应合法");

        // trace-id 必须沿传
        assert_eq!(
            hex_encode(&trace_id),
            "0af7651916cd43dd8448eb211c80319c",
            "trace-id 必须与入站一致"
        );
        assert!(sampled, "采样标志必须沿传");
        // parent_span_id 不等于入站的 span-id（因为 enter 生成了新 span）
        // 但出站的 parent-id 必须是当前 span 的新 id（非全零）
        assert_ne!(
            hex_encode(&parent_span_id),
            "0000000000000000",
            "出站 parent-span-id 不应全零"
        );
    }

    #[test]
    fn root_trace_generates_new_trace_id() {
        let _guard = enter_trace_context(None, "root");
        let outbound = current_outbound_traceparent().expect("根 span 也应有出站 traceparent");
        let (trace_id, _, _) = parse_traceparent(&outbound).expect("应合法");
        assert_ne!(
            hex_encode(&trace_id),
            "00000000000000000000000000000000",
            "根 span 应生成新 trace-id"
        );
    }

    #[test]
    fn no_context_returns_none() {
        // 确保无活跃上下文时返回 None（不注入 header）
        CURRENT_TRACE.with(|c| *c.borrow_mut() = None);
        assert!(current_outbound_traceparent().is_none());
    }

    #[test]
    fn guard_restores_previous_context() {
        // 设置第一层
        let _g1 = enter_trace_context(None, "outer");
        let outer_tp = current_outbound_traceparent().unwrap();

        // 进入第二层
        {
            let _g2 = enter_trace_context(Some(&outer_tp), "inner");
            let inner_tp = current_outbound_traceparent().unwrap();
            assert_ne!(inner_tp, outer_tp, "内层 span 应有不同的 span-id");
        }

        // 退出第二层后应恢复第一层
        let restored = current_outbound_traceparent().unwrap();
        assert_eq!(restored, outer_tp, "guard drop 后应恢复外层上下文");
    }

    #[test]
    fn with_root_trace_works() {
        let result = with_root_trace("api_entry", || {
            assert!(current_outbound_traceparent().is_some(), "闭包内应有上下文");
            42
        });
        assert_eq!(result, 42);
        assert!(current_outbound_traceparent().is_none(), "闭包外应无上下文");
    }

    #[test]
    fn span_ids_are_unique_within_process() {
        // 连续生成 100 个 span-id，全部不同（序列号递增保证唯一性）
        let mut ids = std::collections::HashSet::new();
        for _ in 0..100 {
            ids.insert(new_span_id());
        }
        assert_eq!(ids.len(), 100, "100 个 span-id 应全部唯一");
    }

    #[test]
    fn trace_ids_are_unique_within_process() {
        let mut ids = std::collections::HashSet::new();
        for _ in 0..100 {
            ids.insert(new_trace_id());
        }
        assert_eq!(ids.len(), 100, "100 个 trace-id 应全部唯一");
    }
}

#[cfg(test)]
mod w3c_trace_tests {
    use super::*;

    const VALID: &str = "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331-01";

    #[test]
    fn parse_valid_header() {
        let (trace_id, span_id, sampled) = parse_traceparent(VALID).expect("合法头解析");
        assert_eq!(trace_id, [0x0a, 0xf7, 0x65, 0x19, 0x16, 0xcd, 0x43, 0xdd, 0x84, 0x48, 0xeb, 0x21, 0x1c, 0x80, 0x31, 0x9c]);
        assert_eq!(span_id, [0xb7, 0xad, 0x6b, 0x71, 0x69, 0x20, 0x33, 0x31]);
        assert!(sampled, "flags=01 已采样");
    }

    #[test]
    fn parse_rejects_malformed() {
        for bad in [
            "",                       // 空
            "garbage",                // 非结构
            "00-short-b7ad6b7169203331-01", // trace_id 短
            "00-0af7651916cd43dd8448eb211c80319c-short-01", // span 短
            "00-0af7651916cd43dd8448eb211c80319c-b7ad6b7169203331", // 缺 flags
            "00-00000000000000000000000000000000-b7ad6b7169203331-01", // 全零 trace
            "00-0af7651916cd43dd8448eb211c80319c-0000000000000000-01", // 全零 span
        ] {
            assert!(parse_traceparent(bad).is_none(), "应拒: {bad:?}");
        }
    }

    #[test]
    fn outbound_roundtrip() {
        // enter → current_outbound 生成同 trace 的新 span
        let _g = enter_trace_context(Some(VALID), "probe");
        let out = current_outbound_traceparent().expect("出站头");
        let (t, _s, _) = parse_traceparent(&out).expect("出站头可回解");
        assert_eq!(t, [0x0a, 0xf7, 0x65, 0x19, 0x16, 0xcd, 0x43, 0xdd, 0x84, 0x48, 0xeb, 0x21, 0x1c, 0x80, 0x31, 0x9c], "trace_id 传播");
    }

    #[test]
    fn root_trace_executes_closure() {
        let hit = with_root_trace("root_probe", || 42);
        assert_eq!(hit, 42, "闭包执行");
    }

    #[test]
    fn no_context_outbound_none() {
        // 无活跃上下文（thread-local 空）→ None（此测试在独立线程跑避免污染）
        let out = std::thread::spawn(|| current_outbound_traceparent())
            .join()
            .unwrap();
        assert!(out.is_none(), "裸线程无上下文");
    }
}
