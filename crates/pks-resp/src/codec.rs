//! RESP2 编解码（手写——5 种帧型纯文本协议，见 lib.rs 定位说明）
//!
//! 帧型（Redis 客户端实际使用的子集）：
//! - 请求：`*N\r\n$len\r\n...` Array of Bulk String（redis-cli 路径）
//! - 请求：`PING\r\n` inline（telnet 手测路径）
//! - 响应：`+OK\r\n` Simple / `-ERR ...\r\n` Error / `:123\r\n` Integer /
//!   `$5\r\nhello\r\n` Bulk（`$-1\r\n` = nil）/ `*N\r\n...` Array（`*-1\r\n` = nil）

use std::io;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// 单条命令最大字节数（64KB——redis-cli 命令远小于此，防恶意分配）
pub const MAX_COMMAND_BYTES: u32 = 64 * 1024;
/// 单个 bulk 元素最大字节数（32KB——P1 是 String KV 面，大 value 走 PAX 列存形态）
pub const MAX_BULK_BYTES: u32 = 32 * 1024;

/// 解码后的命令（参数按到达顺序，全为字节串——命令名小写化由 handlers 做）
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub args: Vec<Vec<u8>>,
}

impl Command {
    /// 命令名（首参数，已小写）；空命令返回空串
    pub fn name(&self) -> String {
        self.args
            .first()
            .map(|a| String::from_utf8_lossy(a).to_lowercase())
            .unwrap_or_default()
    }
}

/// 读一条完整命令（Array 或 inline）。流关闭返回 `Ok(None)`。
pub async fn read_command<R: AsyncReadExt + Unpin>(r: &mut R) -> io::Result<Option<Command>> {
    // 偷看首字节判断帧型（peek 语义：读 1 字节，inline 路径将其回填缓冲）
    let mut first = [0u8; 1];
    match r.read(&mut first).await {
        Ok(0) => return Ok(None),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e),
    }
    if first[0] == b'*' {
        read_array_command(r).await.map(Some)
    } else {
        read_inline_command(r, first[0]).await.map(Some)
    }
}

/// `*N\r\n$len\r\n...\r\n` ... Array of Bulk String
async fn read_array_command<R: AsyncReadExt + Unpin>(r: &mut R) -> io::Result<Command> {
    let n = read_int_line(r).await?;
    // 上限防炸：64K 参数 / 负数非法
    if n < 0 || n > 1024 {
        return Err(proto_err("invalid array length"));
    }
    let mut args = Vec::with_capacity(n as usize);
    for _ in 0..n {
        let mut tag = [0u8; 1];
        r.read_exact(&mut tag).await?;
        if tag[0] != b'$' {
            return Err(proto_err("expecting bulk '$' in array"));
        }
        let len = read_int_line(r).await?;
        if len < 0 || len > MAX_BULK_BYTES as i64 {
            return Err(proto_err("bulk length out of range"));
        }
        let mut buf = vec![0u8; len as usize];
        r.read_exact(&mut buf).await?;
        expect_crlf(r).await?;
        args.push(buf);
    }
    Ok(Command { args })
}

/// inline：读到行尾，按空白切分（redis-cli 不用；telnet/压测脚本用）
async fn read_inline_command<R: AsyncReadExt + Unpin>(
    r: &mut R,
    first: u8,
) -> io::Result<Command> {
    let mut line = Vec::with_capacity(128);
    line.push(first);
    read_until_crlf(r, &mut line, MAX_COMMAND_BYTES as usize).await?;
    let args = line
        .split(|&b| b == b' ' || b == b'\t')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_vec())
        .collect();
    Ok(Command { args })
}

/// 响应编码：写端不再做零拷贝优化（P1 冒烟量级），统一 Vec 拼装
#[derive(Debug, Clone, PartialEq)]
pub enum Reply {
    Simple(String),
    Error(String),
    Integer(i64),
    Bulk(Option<Vec<u8>>),
    Array(Vec<Reply>),
    // ── RESP3 扩展帧型（BATCH-107）：仅协议 ≥3 时由 encode 输出专属帧；
    // RESP2 下分别降级为 Array/Bulk/Simple（官方降级语义）。
    /// Map（key-value 对；RESP2 降级为平铺 Array）
    Map(Vec<(Reply, Reply)>),
    /// Set（成员；RESP2 降级为 Array）
    Set(Vec<Reply>),
    /// Double（浮点；RESP2 降级为 Bulk 文本）
    Double(f64),
    /// Boolean（RESP3 专帧；RESP2 降级为 Integer 0/1）
    Boolean(bool),
    /// RESP3 nil 专帧 `_`（RESP2 降级为 Bulk nil `$-1`）
    Nil,
    /// 空/超时的**数组** nil（RESP2 `*-1`，RESP3 `_`）——BLPOP/BRPOP 超时契约
    /// （BATCH-131）。与 `Nil`（bulk nil）区分：Redis 对超时回 null array。
    NullArray,
    /// RESP3 verbatim string（RESP2 降级为 Bulk）
    Verbatim(Vec<u8>),
    /// RESP3 big number（RESP2 降级为 Bulk 文本）
    BigNumber(String),
}

/// 连接协议版本（HELLO 协商结果；默认 RESP2）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Protocol {
    Resp2,
    Resp3,
}

impl Default for Protocol {
    fn default() -> Self {
        Protocol::Resp2
    }
}

impl Reply {
    pub fn encode(&self) -> Vec<u8> {
        self.encode_proto(Protocol::Resp2)
    }

    /// 按连接协议编码（BATCH-107：RESP3 HELLO 后用专属帧型）。
    pub fn encode_proto(&self, proto: Protocol) -> Vec<u8> {
        let mut out = Vec::with_capacity(64);
        self.encode_into(&mut out, proto);
        out
    }

    fn encode_into(&self, out: &mut Vec<u8>, proto: Protocol) {
        match self {
            Reply::Simple(s) => {
                out.push(b'+');
                out.extend_from_slice(s.as_bytes());
                out.extend_from_slice(b"\r\n");
            }
            Reply::Error(s) => {
                out.push(b'-');
                out.extend_from_slice(s.as_bytes());
                out.extend_from_slice(b"\r\n");
            }
            Reply::Integer(i) => {
                out.push(b':');
                out.extend_from_slice(i.to_string().as_bytes());
                out.extend_from_slice(b"\r\n");
            }
            Reply::Bulk(None) => {
                // RESP3 nil 专帧；RESP2 保持 $-1（libpq 式 null bulk）
                if proto == Protocol::Resp3 {
                    out.extend_from_slice(b"_\r\n");
                } else {
                    out.extend_from_slice(b"$-1\r\n");
                }
            }
            Reply::Bulk(Some(b)) => {
                out.push(b'$');
                out.extend_from_slice(b.len().to_string().as_bytes());
                out.extend_from_slice(b"\r\n");
                out.extend_from_slice(b);
                out.extend_from_slice(b"\r\n");
            }
            Reply::Array(items) => {
                out.push(b'*');
                out.extend_from_slice(items.len().to_string().as_bytes());
                out.extend_from_slice(b"\r\n");
                for item in items {
                    item.encode_into(out, proto);
                }
            }
            // ── RESP3 帧型（含 RESP2 降级）──
            Reply::Map(pairs) => {
                if proto == Protocol::Resp3 {
                    out.push(b'%');
                    out.extend_from_slice(pairs.len().to_string().as_bytes());
                    out.extend_from_slice(b"\r\n");
                    for (k, v) in pairs {
                        k.encode_into(out, proto);
                        v.encode_into(out, proto);
                    }
                } else {
                    out.push(b'*');
                    out.extend_from_slice((pairs.len() * 2).to_string().as_bytes());
                    out.extend_from_slice(b"\r\n");
                    for (k, v) in pairs {
                        k.encode_into(out, proto);
                        v.encode_into(out, proto);
                    }
                }
            }
            Reply::Set(members) => {
                if proto == Protocol::Resp3 {
                    out.push(b'~');
                    out.extend_from_slice(members.len().to_string().as_bytes());
                    out.extend_from_slice(b"\r\n");
                    for m in members {
                        m.encode_into(out, proto);
                    }
                } else {
                    out.push(b'*');
                    out.extend_from_slice(members.len().to_string().as_bytes());
                    out.extend_from_slice(b"\r\n");
                    for m in members {
                        m.encode_into(out, proto);
                    }
                }
            }
            Reply::Double(f) => {
                if proto == Protocol::Resp3 {
                    out.push(b',');
                    out.extend_from_slice(format!("{f}").as_bytes());
                    out.extend_from_slice(b"\r\n");
                } else {
                    let s = format!("{f}");
                    out.push(b'$');
                    out.extend_from_slice(s.len().to_string().as_bytes());
                    out.extend_from_slice(b"\r\n");
                    out.extend_from_slice(s.as_bytes());
                    out.extend_from_slice(b"\r\n");
                }
            }
            Reply::Boolean(b) => {
                if proto == Protocol::Resp3 {
                    out.extend_from_slice(if *b { b"#t\r\n" } else { b"#f\r\n" });
                } else {
                    out.extend_from_slice(if *b { b":1\r\n" } else { b":0\r\n" });
                }
            }
            Reply::Nil => {
                if proto == Protocol::Resp3 {
                    out.extend_from_slice(b"_\r\n");
                } else {
                    out.extend_from_slice(b"$-1\r\n");
                }
            }
            Reply::NullArray => {
                if proto == Protocol::Resp3 {
                    out.extend_from_slice(b"_\r\n");
                } else {
                    out.extend_from_slice(b"*-1\r\n");
                }
            }
            Reply::Verbatim(b) => {
                if proto == Protocol::Resp3 {
                    out.push(b'=');
                    // txt: 前缀 + payload（RESP3 verbatim 三字符前缀规范）
                    out.extend_from_slice((b.len() + 4).to_string().as_bytes());
                    out.extend_from_slice(b"\r\ntxt:");
                    out.extend_from_slice(b);
                    out.extend_from_slice(b"\r\n");
                } else {
                    out.push(b'$');
                    out.extend_from_slice(b.len().to_string().as_bytes());
                    out.extend_from_slice(b"\r\n");
                    out.extend_from_slice(b);
                    out.extend_from_slice(b"\r\n");
                }
            }
            Reply::BigNumber(n) => {
                if proto == Protocol::Resp3 {
                    out.push(b'(');
                    out.extend_from_slice(n.as_bytes());
                    out.extend_from_slice(b"\r\n");
                } else {
                    out.push(b'$');
                    out.extend_from_slice(n.len().to_string().as_bytes());
                    out.extend_from_slice(b"\r\n");
                    out.extend_from_slice(n.as_bytes());
                    out.extend_from_slice(b"\r\n");
                }
            }
        }
    }

    pub fn ok() -> Self {
        Reply::Simple("OK".into())
    }

    pub fn err(msg: impl Into<String>) -> Self {
        Reply::Error(format!("ERR {}", msg.into()))
    }

    /// 原生错误码形（不带 ERR 前缀）：BUSYGROUP / NOGROUP 等连字错误码在
    /// Redis 协议里是独立 error word，加 ERR 会破坏客户端按错误码分派。
    pub fn raw_err(msg: impl Into<String>) -> Self {
        Reply::Error(msg.into())
    }
}

/// 写响应并 flush
pub async fn write_reply<W: AsyncWriteExt + Unpin>(
    w: &mut W,
    reply: &Reply,
) -> io::Result<()> {
    w.write_all(&reply.encode()).await?;
    w.flush().await
}

/// 多条响应一次编码一次写出（流水线批写：N 条回复 1 次 syscall 而非 N 次）。
/// proto（BATCH-107）：per-connection 协议版本——HELLO 3 协商后批内全部
/// 回复按 RESP3 帧型编码。
pub async fn write_replies<W: AsyncWriteExt + Unpin>(
    w: &mut W,
    replies: &[Reply],
    proto: Protocol,
) -> io::Result<()> {
    let mut out = Vec::with_capacity(replies.len() * 8);
    for r in replies {
        r.encode_into(&mut out, proto);
    }
    w.write_all(&out).await?;
    w.flush().await
}

// ── 流水线批读（v7e）：内部缓冲 + 同步解析 ────────────────────────────
//
// P1 版每命令多次小 read syscall（每 bulk 至少 3 次），P=50 流水线下
// syscalls/批 = O(50×3+)，把服务端钉在 ~200-450K ops/s。批读缓冲把
// syscall 摊到每缓冲块一次，解析纯内存切片。

/// 流水线读缓冲：8KB 内部缓冲，从流补货后同步切出尽可能多的完整命令。
pub struct RespReadBuf {
    buf: Vec<u8>,
    /// buf 已消费起点（命令解析游标）
    pos: usize,
}

impl RespReadBuf {
    pub fn new() -> Self {
        Self { buf: Vec::with_capacity(8 * 1024), pos: 0 }
    }

    /// 直接向内部缓冲注入原始字节（fuzz / 单元测试专用入口）。
    ///
    /// 生产代码只经 `read_commands`（异步 socket 补货）填充缓冲；此方法把
    /// 同步解析核心（parse_command / take_command）暴露给 cargo-fuzz 与
    /// crate 内单元测试，对不可信网络输入做畸形/截断/超长鲁棒性验证。
    /// `cfg(fuzzing)` 由 cargo-fuzz 对整张依赖图设置，生产构建不含此方法。
    #[cfg(any(test, fuzzing))]
    #[doc(hidden)]
    pub fn feed_bytes(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// 补货并解析一批命令。返回 Ok(None) = 对端关闭；协议错透传。
    pub async fn read_commands<R: AsyncReadExt + Unpin>(
        &mut self,
        r: &mut R,
    ) -> io::Result<Option<()>> {
        loop {
            // 1) 缓冲内已有 ≥1 条完整命令即返回（上限 256 条/批）
            let mut probe = self.pos;
            let mut count = 0;
            while count < 256 {
                match parse_command(&self.buf[probe..])? {
                    Some((_, consumed)) => {
                        probe += consumed;
                        count += 1;
                    }
                    None => break,
                }
            }
            if count > 0 {
                return Ok(Some(()));
            }
            // 2) 压实未消费区并补货 8KB
            self.buf.drain(..self.pos);
            self.pos = 0;
            let old_len = self.buf.len();
            if self.buf.capacity() < old_len + 8 * 1024 {
                self.buf.reserve(8 * 1024);
            }
            self.buf.resize(old_len + 8 * 1024, 0);
            let n = r.read(&mut self.buf[old_len..]).await?;
            self.buf.truncate(old_len + n);
            if n == 0 {
                return Ok(None); // 对端关闭且无残留
            }
        }
    }

    /// 取出一条已解析的命令（消费游标推进）。无则 None。
    /// 空 inline 行（纯 CRLF）按 Redis 契约静默跳过——真 Redis 对空行零回复
    ///（nc 实测 2026-09-21：`PING\r\n\r\nPING\r\n` → 两个 +PONG，无 ERR）；
    /// redis-cli --pipe 每批结尾的空行使旧实现回 "ERR empty command"。
    pub fn take_command(&mut self) -> Option<Command> {
        loop {
            let (cmd, consumed) = parse_command(&self.buf[self.pos..]).ok()??;
            self.pos += consumed;
            if !cmd.args.is_empty() {
                return Some(cmd);
            }
            // 空命令（空行/空数组）：游标已推进，继续取下一条
        }
    }
}

impl Default for RespReadBuf {
    fn default() -> Self {
        Self::new()
    }
}

/// 同步解析一条完整命令。Some((cmd, consumed))；None = 数据不完整；
/// Err = 协议错误。
fn parse_command(buf: &[u8]) -> io::Result<Option<(Command, usize)>> {
    if buf.is_empty() {
        return Ok(None);
    }
    if buf[0] == b'*' {
        let Some((n, mut p)) = parse_int_line(buf, 1)? else {
            return Ok(None);
        };
        if n < 0 || n > 1024 {
            return Err(proto_err("invalid array length"));
        }
        let mut args = Vec::with_capacity(n as usize);
        for _ in 0..n {
            if buf.len() <= p {
                return Ok(None);
            }
            if buf[p] != b'$' {
                return Err(proto_err("expecting bulk '$' in array"));
            }
            let Some((len, q)) = parse_int_line(buf, p + 1)? else {
                return Ok(None);
            };
            p = q;
            if len < 0 || len > MAX_BULK_BYTES as i64 {
                return Err(proto_err("bulk length out of range"));
            }
            let end = p.checked_add(len as usize).and_then(|e| e.checked_add(2));
            let Some(end) = end else {
                return Err(proto_err("bulk length out of range"));
            };
            if buf.len() < end {
                return Ok(None);
            }
            if &buf[end - 2..end] != b"\r\n" {
                return Err(proto_err("expecting CRLF after bulk"));
            }
            args.push(buf[p..p + len as usize].to_vec());
            p = end;
        }
        Ok(Some((Command { args }, p)))
    } else {
        // inline：CRLF 行
        let Some(nl) = buf.windows(2).position(|w| w == b"\r\n") else {
            // 超长防御
            if buf.len() > MAX_COMMAND_BYTES as usize {
                return Err(proto_err("inline command too long"));
            }
            return Ok(None);
        };
        let line = &buf[..nl];
        let args = line
            .split(|b| *b == b' ' || *b == b'\t')
            .filter(|s| !s.is_empty())
            .map(|s| s.to_vec())
            .collect();
        Ok(Some((Command { args }, nl + 2)))
    }
}

/// 同步版整型行解析（*N / $len 头）。None = 不完整；Err = 非法。
fn parse_int_line(buf: &[u8], mut p: usize) -> io::Result<Option<(i64, usize)>> {
    let start = p;
    loop {
        if p >= buf.len() {
            return Ok(None);
        }
        if p - start > 32 {
            return Err(proto_err("integer line too long"));
        }
        if buf[p] == b'\r' {
            if p + 1 >= buf.len() {
                return Ok(None);
            }
            if buf[p + 1] != b'\n' {
                return Err(proto_err("expecting LF after CR"));
            }
            let s = std::str::from_utf8(&buf[start..p])
                .map_err(|_| proto_err("invalid integer line"))?;
            let v: i64 = s
                .parse()
                .map_err(|_| proto_err("invalid integer line"))?;
            return Ok(Some((v, p + 2)));
        }
        if !(buf[p].is_ascii_digit() || buf[p] == b'-') {
            return Err(proto_err("invalid integer line"));
        }
        p += 1;
    }
}

// ── 内部：行读取辅助 ─────────────────────────────────────────────────

fn proto_err(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("RESP protocol: {msg}"))
}

/// 读 `\r\n` 结尾的整数字符串行（长度头），返回 i64
async fn read_int_line<R: AsyncReadExt + Unpin>(r: &mut R) -> io::Result<i64> {
    let mut line = Vec::with_capacity(12);
    read_until_crlf(r, &mut line, 32).await?;
    let s = std::str::from_utf8(&line).map_err(|_| proto_err("non-utf8 length line"))?;
    s.parse::<i64>().map_err(|_| proto_err("invalid integer line"))
}

/// 读到 `\r\n`（不含），越界（> max）报协议错——防无界内存
async fn read_until_crlf<R: AsyncReadExt + Unpin>(
    r: &mut R,
    buf: &mut Vec<u8>,
    max: usize,
) -> io::Result<()> {
    loop {
        let mut byte = [0u8; 1];
        r.read_exact(&mut byte).await?;
        if byte[0] == b'\r' {
            let mut lf = [0u8; 1];
            r.read_exact(&mut lf).await?;
            if lf[0] != b'\n' {
                return Err(proto_err("expecting LF after CR"));
            }
            return Ok(());
        }
        buf.push(byte[0]);
        if buf.len() > max {
            return Err(proto_err("line too long"));
        }
    }
}

/// bulk 数据体后的 `\r\n`
async fn expect_crlf<R: AsyncReadExt + Unpin>(r: &mut R) -> io::Result<()> {
    let mut crlf = [0u8; 2];
    r.read_exact(&mut crlf).await?;
    if &crlf != b"\r\n" {
        return Err(proto_err("expecting CRLF after bulk payload"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::BufReader;

    async fn decode(input: &[u8]) -> Option<Command> {
        let mut r = BufReader::new(input);
        read_command(&mut r).await.unwrap()
    }

    // ── feed_bytes + take_command 同步路径鲁棒性（resp_parser_fuzz 的常驻回归版）──
    // fuzz counterpart 见 fuzz/fuzz_targets/resp_parser_fuzz.rs：畸形/截断/超长
    // 输入下解析器不得 panic、不得死循环。

    /// 确定性伪随机字节（LCG）全量驱动同步解析：262 组畸形输入
    #[test]
    fn feed_bytes_malformed_input_never_panics() {
        let mut s: u64 = 0x9E37_79B9_7F4A_7C15;
        for case in 0..262u64 {
            let len = (case % 64 + 1) as usize;
            let mut data = Vec::with_capacity(len);
            for _ in 0..len {
                s = s
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                data.push((s >> 33) as u8);
            }
            let mut rb = RespReadBuf::new();
            rb.feed_bytes(&data);
            let mut guard = 0;
            while let Some(_cmd) = rb.take_command() {
                guard += 1;
                assert!(guard < 10_000, "take_command must terminate");
            }
        }
    }

    /// 定向对抗样本：协议错 / 截断 / 越界长度 / 负长度 / 溢出 / 超长行
    #[test]
    fn feed_bytes_adversarial_samples() {
        let long_inline = vec![b'x'; 70_000];
        let samples: Vec<&[u8]> = vec![
            b"*",
            b"*\r",
            b"*\r\n",
            b"*-\r\n",
            b"*1025\r\n",
            b"*999999999999999999999\r\n",
            b"*1\r\n$",
            b"*1\r\n$\r\n",
            b"*1\r\n$-1\r\n",
            b"*1\r\n$-2\r\n",
            b"*1\r\n$4\r\nPIN",
            b"*1\r\n$4\r\nPINX",
            b"*1\r\n$4\r\nPING\r",
            b"*1\r\n$4\r\nPING\n",
            b"*1\r\nX4\r\nPING\r\n",
            b"$5\r\nhello\r\n",
            b"\r\n\r\n\r\n",
            b" ",
            b"*2\r\n$4\r\nPING\r\n",
            b"*1\r\n$0\r\n\r\n",
            &[b'*'; 40],
            &long_inline,
        ];
        for s in samples {
            let mut rb = RespReadBuf::new();
            rb.feed_bytes(s);
            let mut guard = 0;
            while let Some(_cmd) = rb.take_command() {
                guard += 1;
                assert!(guard < 10_000, "take_command must terminate");
            }
        }
    }

    /// Array of Bulk：redis-cli 主路径
    #[tokio::test]
    async fn array_command_ping() {
        let cmd = decode(b"*1\r\n$4\r\nPING\r\n").await.unwrap();
        assert_eq!(cmd.args, vec![b"PING".to_vec()]);
        assert_eq!(cmd.name(), "ping");
    }

    #[tokio::test]
    async fn array_command_get() {
        let cmd = decode(b"*2\r\n$3\r\nGET\r\n$3\r\nfoo\r\n").await.unwrap();
        assert_eq!(cmd.args, vec![b"GET".to_vec(), b"foo".to_vec()]);
        assert_eq!(cmd.name(), "get");
    }

    /// inline：telnet 手测路径
    #[tokio::test]
    async fn inline_command() {
        let cmd = decode(b"PING\r\n").await.unwrap();
        assert_eq!(cmd.args, vec![b"PING".to_vec()]);
    }

    #[tokio::test]
    async fn inline_multi_args_split_by_space() {
        let cmd = decode(b"SET key value\r\n").await.unwrap();
        assert_eq!(
            cmd.args,
            vec![b"SET".to_vec(), b"key".to_vec(), b"value".to_vec()]
        );
    }

    /// 空参数（Array 0 元素）不 panic
    #[tokio::test]
    async fn empty_array() {
        let cmd = decode(b"*0\r\n").await.unwrap();
        assert!(cmd.args.is_empty());
        assert_eq!(cmd.name(), "");
    }

    /// 流关闭 = None
    #[tokio::test]
    async fn eof_returns_none() {
        assert!(decode(b"").await.is_none());
    }

    /// 长度头非法（非数字）→ 协议错
    #[tokio::test]
    async fn bad_int_line_rejected() {
        let mut r = BufReader::new(&b"*x\r\n"[..]);
        assert!(read_command(&mut r).await.is_err());
    }

    /// bulk 缺 CRLF → 协议错
    #[tokio::test]
    async fn bulk_missing_crlf_rejected() {
        let mut r = BufReader::new(&b"*1\r\n$4\r\nPINX"[..]);
        assert!(read_command(&mut r).await.is_err());
    }

    // ── 响应编码 ──────────────────────────────────────────────────

    #[test]
    fn reply_simple_ok() {
        assert_eq!(Reply::ok().encode(), b"+OK\r\n");
    }

    #[test]
    fn reply_error() {
        assert_eq!(Reply::err("unknown command").encode(), b"-ERR unknown command\r\n");
    }

    #[test]
    fn reply_integer() {
        assert_eq!(Reply::Integer(42).encode(), b":42\r\n");
        assert_eq!(Reply::Integer(-1).encode(), b":-1\r\n");
    }

    #[test]
    fn reply_bulk_some_none() {
        assert_eq!(Reply::Bulk(Some(b"hello".to_vec())).encode(), b"$5\r\nhello\r\n");
        assert_eq!(Reply::Bulk(None).encode(), b"$-1\r\n");
    }

    #[test]
    fn reply_array_nested() {
        let r = Reply::Array(vec![Reply::Bulk(Some(b"a".into())), Reply::Bulk(None)]);
        assert_eq!(r.encode(), b"*2\r\n$1\r\na\r\n$-1\r\n");
    }

    /// SCAN 响应形态：Array[游标 Bulk, Array[Bulk...]]
    #[test]
    fn reply_scan_shape() {
        let r = Reply::Array(vec![
            Reply::Bulk(Some(b"0".to_vec())),
            Reply::Array(vec![Reply::Bulk(Some(b"k1".to_vec()))]),
        ]);
        assert_eq!(r.encode(), b"*2\r\n$1\r\n0\r\n*1\r\n$2\r\nk1\r\n");
    }
}

#[cfg(test)]
mod resp3_tests {
    use super::*;

    /// RESP3 Map 帧（%N）与 RESP2 降级（平铺 *2N）
    #[test]
    fn map_encoding_both_protocols() {
        let m = Reply::Map(vec![
            (Reply::Bulk(Some(b"proto".to_vec())), Reply::Integer(3)),
        ]);
        assert_eq!(m.encode_proto(Protocol::Resp3), b"%1\r\n$5\r\nproto\r\n:3\r\n");
        assert_eq!(m.encode_proto(Protocol::Resp2), b"*2\r\n$5\r\nproto\r\n:3\r\n");
    }

    /// RESP3 Set（~N）/ Double（,）/ Boolean（#t #f）/ nil（_）
    #[test]
    fn resp3_frame_types() {
        assert_eq!(
            Reply::Set(vec![Reply::Bulk(Some(b"a".to_vec()))]).encode_proto(Protocol::Resp3),
            b"~1\r\n$1\r\na\r\n"
        );
        assert_eq!(Reply::Double(1.5).encode_proto(Protocol::Resp3), b",1.5\r\n");
        assert_eq!(Reply::Double(1.5).encode_proto(Protocol::Resp2), b"$3\r\n1.5\r\n");
        assert_eq!(Reply::Boolean(true).encode_proto(Protocol::Resp3), b"#t\r\n");
        assert_eq!(Reply::Boolean(true).encode_proto(Protocol::Resp2), b":1\r\n");
        assert_eq!(Reply::Nil.encode_proto(Protocol::Resp3), b"_\r\n");
        // RESP2 下 nil bulk 语义保持
        assert_eq!(Reply::Bulk(None).encode_proto(Protocol::Resp2), b"$-1\r\n");
        assert_eq!(Reply::Bulk(None).encode_proto(Protocol::Resp3), b"_\r\n");
    }

    /// BigNumber 与 Verbatim 的双协议形态
    #[test]
    fn bignum_verbatim() {
        assert_eq!(
            Reply::BigNumber("12345678901234567890".into()).encode_proto(Protocol::Resp3),
            b"(12345678901234567890\r\n"
        );
        assert_eq!(
            Reply::Verbatim(b"hello".to_vec()).encode_proto(Protocol::Resp3),
            b"=9\r\ntxt:hello\r\n"
        );
    }
}
