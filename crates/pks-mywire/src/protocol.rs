//! MySQL 文本协议封帧与 COM 解析 + 应答编码（二期：真实客户端兼容面）。
//!
//! 报文格式（MySQL Client/Server Protocol）：3 字节小端长度（≤ 0x00FFFFFF）+
//! 1 字节序列号 + payload。详见 MySQL 官方协议文档 "Basic Blocks"。
//!
//! 二期新增（2026-10-07）：lenenc 编码原语、OK/ERR/EOF 包、ColumnDefinition41、
//! 文本行包、HandshakeResponse41 解析、能力位/状态位常量——对齐真实 mysql
//! 客户端（mysql CLI / Connector-J / mysqlslap）的握手与结果集消费路径。

use bytes::{Buf, BufMut, BytesMut};

/// payload 长度上限（3 字节）。查询/应答超长需分片，服务端按 continuation 合并。
pub const MAX_PAYLOAD: usize = 0x00FF_FFFF;

// ─────────────────────────────────────────────────────────────────────────────
// 能力位（Capability Flags，MySQL 官方协议 "Connection Phase"）
// ─────────────────────────────────────────────────────────────────────────────

pub const CLIENT_LONG_PASSWORD: u32 = 1 << 0;
pub const CLIENT_FOUND_ROWS: u32 = 1 << 1;
pub const CLIENT_LONG_FLAG: u32 = 1 << 2;
pub const CLIENT_CONNECT_WITH_DB: u32 = 1 << 3;
pub const CLIENT_NO_SCHEMA: u32 = 1 << 4;
pub const CLIENT_COMPRESS: u32 = 1 << 5;
pub const CLIENT_LOCAL_FILES: u32 = 1 << 7;
pub const CLIENT_PROTOCOL_41: u32 = 1 << 9;
pub const CLIENT_SSL: u32 = 1 << 11;
pub const CLIENT_TRANSACTIONS: u32 = 1 << 13;
pub const CLIENT_SECURE_CONNECTION: u32 = 1 << 15;
pub const CLIENT_MULTI_STATEMENTS: u32 = 1 << 16;
pub const CLIENT_MULTI_RESULTS: u32 = 1 << 17;
pub const CLIENT_PS_MULTI_RESULTS: u32 = 1 << 18;
pub const CLIENT_PLUGIN_AUTH: u32 = 1 << 19;
pub const CLIENT_CONNECT_ATTRS: u32 = 1 << 20;
pub const CLIENT_PLUGIN_AUTH_LENENC: u32 = 1 << 21;
pub const CLIENT_DEPRECATE_EOF: u32 = 1 << 24;

/// 服务端宣告的能力面：PROTOCOL_41 + SECURE_CONNECTION + PLUGIN_AUTH +
/// CONNECT_WITH_DB + LONG_PASSWORD/FOUND_ROWS/LONG_FLAG + TRANSACTIONS +
/// MULTI_STATEMENTS/MULTI_RESULTS。不宣告：COMPRESS（未实现压缩帧）、
/// LOCAL_FILES、DEPRECATE_EOF（结果集统一 EOF 终结——老协议形态所有客户端
/// 兼容）。**SSL 按配置动态宣告**（`server_capabilities(tls)`）：配置了 TLS
/// 材料 → 加 CLIENT_SSL——真实客户端（mysql CLI --ssl-mode=REQUIRED /
/// mysql_async ssl_opts）升级前会检查服务端能力位，不宣告即拒绝 TLS
///（BATCH-111：手写测试客户端不查能力位，此前测不出这个缺口）。
pub const SERVER_CAPABILITIES: u32 = CLIENT_LONG_PASSWORD
    | CLIENT_FOUND_ROWS
    | CLIENT_LONG_FLAG
    | CLIENT_CONNECT_WITH_DB
    | CLIENT_PROTOCOL_41
    | CLIENT_TRANSACTIONS
    | CLIENT_SECURE_CONNECTION
    | CLIENT_MULTI_STATEMENTS
    | CLIENT_MULTI_RESULTS
    | CLIENT_PLUGIN_AUTH;

/// 实际宣告能力（TLS 配置时叠加 CLIENT_SSL）。
pub fn server_capabilities(tls_enabled: bool) -> u32 {
    if tls_enabled {
        SERVER_CAPABILITIES | CLIENT_SSL
    } else {
        SERVER_CAPABILITIES
    }
}

/// 服务端状态位（OK/EOF 包尾部）。
pub const SERVER_STATUS_IN_TRANS: u16 = 0x0001;
pub const SERVER_STATUS_AUTOCOMMIT: u16 = 0x0002;
pub const SERVER_MORE_RESULTS_EXISTS: u16 = 0x0008;

/// 服务的 auth 插件名（握手宣告 + AuthSwitch 目标）。
pub const AUTH_PLUGIN_NAME: &str = "mysql_native_password";

// ─────────────────────────────────────────────────────────────────────────────
// MySQL 列类型码（Column Definition type 字段）
// ─────────────────────────────────────────────────────────────────────────────

pub const MYSQL_TYPE_DECIMAL: u8 = 0x00;
pub const MYSQL_TYPE_TINY: u8 = 0x01;
pub const MYSQL_TYPE_SHORT: u8 = 0x02;
pub const MYSQL_TYPE_LONG: u8 = 0x03;
pub const MYSQL_TYPE_FLOAT: u8 = 0x04;
pub const MYSQL_TYPE_DOUBLE: u8 = 0x05;
pub const MYSQL_TYPE_NULL: u8 = 0x06;
pub const MYSQL_TYPE_TIMESTAMP: u8 = 0x07;
pub const MYSQL_TYPE_LONGLONG: u8 = 0x08;
pub const MYSQL_TYPE_INT24: u8 = 0x09;
pub const MYSQL_TYPE_DATE: u8 = 0x0a;
pub const MYSQL_TYPE_TIME: u8 = 0x0b;
pub const MYSQL_TYPE_DATETIME: u8 = 0x0c;
pub const MYSQL_TYPE_YEAR: u8 = 0x0d;
pub const MYSQL_TYPE_VARCHAR: u8 = 0x0f;
pub const MYSQL_TYPE_BIT: u8 = 0x10;
pub const MYSQL_TYPE_JSON: u8 = 0xf5;
pub const MYSQL_TYPE_NEWDECIMAL: u8 = 0xf6;
pub const MYSQL_TYPE_BLOB: u8 = 0xfc;
pub const MYSQL_TYPE_VAR_STRING: u8 = 0xfd;
pub const MYSQL_TYPE_STRING: u8 = 0xfe;
pub const MYSQL_TYPE_GEOMETRY: u8 = 0xff;

/// 列字符集：utf8_general_ci（33）文本 / binary（63）数值与二进制。
pub const CHARSET_UTF8: u16 = 33;
pub const CHARSET_BINARY: u16 = 63;

/// 列 flags：无符号数值列（官方 Column Definition Flags）。
pub const UNSIGNED_FLAG: u16 = 0x0020;

// ─────────────────────────────────────────────────────────────────────────────
// Binary Protocol Resultset Row 值编码原语（官方 "Binary Protocol Value"）
// ─────────────────────────────────────────────────────────────────────────────

/// LONGLONG（0x08）/ LONG 系定长 8 字节小端。
pub fn binary_encode_i64(v: i64) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

/// DOUBLE（0x05）定长 8 字节小端（FLOAT 为 4 字节，由调用方 f32.to_le_bytes）。
pub fn binary_encode_f64(v: f64) -> Vec<u8> {
    v.to_le_bytes().to_vec()
}

/// DATE（0x0a）变长：2B 年 + 1B 月 + 1B 日。
pub fn binary_encode_date((y, m, d): (u16, u8, u8)) -> Vec<u8> {
    let mut p = vec![3u8];
    p.extend_from_slice(&y.to_le_bytes());
    p.push(m);
    p.push(d);
    p
}

/// DATETIME（0x0c）变长：长度字节 7（到秒）/ 11（到微秒），尾零截断。
pub fn binary_encode_datetime(y: u16, mo: u8, d: u8, h: u8, mi: u8, s: u8, us: u32) -> Vec<u8> {
    if us != 0 {
        let mut p = vec![11u8];
        p.extend_from_slice(&y.to_le_bytes());
        p.extend_from_slice(&[mo, d, h, mi, s]);
        p.extend_from_slice(&us.to_le_bytes());
        p
    } else {
        let mut p = vec![7u8];
        p.extend_from_slice(&y.to_le_bytes());
        p.extend_from_slice(&[mo, d, h, mi, s]);
        p
    }
}

/// TIME（0x0b）变长：长度字节 8（到秒）/ 12（到微秒）+ 符号 + 4B 天 +
/// 时分秒 [+ 微秒]。本引擎时间值无日期成分（Time32/Time64 < 1 天），恒
/// 正号 0 天。
pub fn binary_encode_time(h: u32, m: u8, s: u8, us: u32) -> Vec<u8> {
    let mut p = if us != 0 { vec![12u8] } else { vec![8u8] };
    p.push(0u8); // sign：正
    p.extend_from_slice(&0u32.to_le_bytes()); // days
    p.extend_from_slice(&[h as u8, m, s]);
    if us != 0 {
        p.extend_from_slice(&us.to_le_bytes());
    }
    p
}

/// COM 命令（一期文本协议子集 + 二期会话命令 + 二期 prepared statement）。
#[derive(Debug, PartialEq, Eq)]
pub enum Com {
    Query(String),
    InitDb(String),
    FieldList,
    Statistics,
    Ping,
    Quit,
    /// COM_STMT_PREPARE = 0x16：其后为 SQL 文本（C 串）。
    StmtPrepare(String),
    /// COM_STMT_EXECUTE = 0x17：stmt-id + flags + iteration-count + 参数块。
    StmtExecute(StmtExecuteBody),
    /// COM_STMT_CLOSE = 0x19：stmt-id（无应答）。
    StmtClose(u32),
    /// COM_STMT_RESET = 0x1a：stmt-id（应答 OK）。
    StmtReset(u32),
    /// COM_STMT_SEND_LONG_DATA = 0x18：参数分块流送（无应答，累积进 stmt）。
    StmtSendLongData { stmt_id: u32, param_id: u16, data: Vec<u8> },
    Unknown(u8),
}

/// COM_STMT_EXECUTE payload（`?` 参数已解出）。
#[derive(Debug, PartialEq, Eq)]
pub struct StmtExecuteBody {
    pub stmt_id: u32,
    pub params: Vec<Option<Vec<u8>>>,
}

/// 解析报文 payload 首字节为 COM 类型。
pub fn parse_com(payload: &[u8]) -> Com {
    if payload.is_empty() {
        return Com::Unknown(0);
    }
    match payload[0] {
        // COM_QUERY = 0x03，其后为 SQL 文本（以 NUL 结尾的 C 串，截到首个 NUL）
        0x03 => {
            let sql = payload[1..]
                .iter()
                .take_while(|&&b| b != 0)
                .cloned()
                .collect::<Vec<u8>>();
            Com::Query(String::from_utf8_lossy(&sql).into_owned())
        }
        0x0e => Com::Ping,
        0x01 => Com::Quit,
        // COM_INIT_DB = 0x02：库名 C 串（单库语义下仅记录，应答 OK）
        0x02 => {
            let db = payload[1..]
                .iter()
                .take_while(|&&b| b != 0)
                .cloned()
                .collect::<Vec<u8>>();
            Com::InitDb(String::from_utf8_lossy(&db).into_owned())
        }
        // COM_FIELD_LIST = 0x04（mysql CLI 自动补全用；v1 拒绝）
        0x04 => Com::FieldList,
        // COM_STATISTICS = 0x09（mysqladmin status）
        0x09 => Com::Statistics,
        // COM_STMT_PREPARE = 0x16：SQL 文本 C 串
        0x16 => {
            let sql = payload[1..]
                .iter()
                .take_while(|&&b| b != 0)
                .cloned()
                .collect::<Vec<u8>>();
            Com::StmtPrepare(String::from_utf8_lossy(&sql).into_owned())
        }
        // COM_STMT_EXECUTE = 0x17：stmt-id(u32 LE) + flags(u8) + iteration-count(u32 LE)
        // + null-bitmap(⌈n/8⌉) + new-params-bound-flag(u8) + [类型区 + 值区]
        0x17 => parse_stmt_execute(payload),
        // COM_STMT_SEND_LONG_DATA = 0x18：stmt-id(u32) + param-id(u16) + 数据（无 NUL 终结）
        0x18 => {
            if payload.len() < 7 {
                return Com::Unknown(0x18);
            }
            let stmt_id = u32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]]);
            let param_id = u16::from_le_bytes([payload[5], payload[6]]);
            Com::StmtSendLongData {
                stmt_id,
                param_id,
                data: payload[7..].to_vec(),
            }
        }
        // COM_STMT_CLOSE = 0x19：stmt-id(u32)，客户端不发 null 终结也不期待应答
        0x19 => {
            if payload.len() < 5 {
                return Com::Unknown(0x19);
            }
            Com::StmtClose(u32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]]))
        }
        // COM_STMT_RESET = 0x1a：stmt-id(u32)，应答 OK
        0x1a => {
            if payload.len() < 5 {
                return Com::Unknown(0x1a);
            }
            Com::StmtReset(u32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]]))
        }
        c => Com::Unknown(c),
    }
}

/// COM_STMT_EXECUTE payload 解析：二进制协议参数协议（MySQL 官方
/// "COM_STMT_EXECUTE"）。返回值区为原始字节（按 MySQL 类型码解读留给
/// 执行层——协议层不做类型语义）。
fn parse_stmt_execute(payload: &[u8]) -> Com {
    // 1(cmd) + 4(stmt_id) + 1(flags) + 4(iter) 最小 10 字节
    if payload.len() < 10 {
        return Com::Unknown(0x17);
    }
    let stmt_id = u32::from_le_bytes([payload[1], payload[2], payload[3], payload[4]]);
    let _flags = payload[5];
    let _iteration = u32::from_le_bytes([payload[6], payload[7], payload[8], payload[9]]);
    let mut p = 10usize;
    // 参数个数无法从报文自明——由执行层按 stmt 已知参数计数回填；协议层
    // 先按"值区在 new-params 区之后"尽力解：需要 param_count 上下文，
    // 故本函数不解析值，返回带原始尾部的中间态。
    // ——但 parse_com 无该上下文，这里返回原始 body 由 serve 层结合 stmt 解。
    let _ = &mut p;
    Com::StmtExecute(StmtExecuteBody {
        stmt_id,
        params: Vec::new(), // 占位：serve 层 parse_execute_params 补齐
    })
}

/// 结合 stmt 的参数计数解析 COM_STMT_EXECUTE 参数块（协议层函数、需
/// param_count 上下文故独立于 parse_com）。格式（官方 Text Protocol 外的
/// Binary Protocol "COM_STMT_EXECUTE"）：
/// null-bitmap(⌈n/8⌉ 字节) + new-params-bound-flag(1) +
/// [types(2n：MySQL 类型码 + unsigned 位) 若 flag=1] + values。
pub fn parse_execute_params(
    payload: &[u8],
    param_count: usize,
) -> Option<Vec<Option<StmtParamValue>>> {
    if param_count == 0 {
        return Some(Vec::new());
    }
    let mut p = 10usize; // 跳过 cmd/stmt-id/flags/iteration
    let bitmap_len = param_count.div_ceil(8);
    if payload.len() < p + bitmap_len + 1 {
        return None;
    }
    let bitmap = &payload[p..p + bitmap_len];
    p += bitmap_len;
    let new_bound = payload[p] == 1;
    p += 1;
    let mut types = Vec::with_capacity(param_count);
    if new_bound {
        if payload.len() < p + param_count * 2 {
            return None;
        }
        for _ in 0..param_count {
            types.push((payload[p], payload[p + 1]));
            p += 2;
        }
    }
    let mut out = Vec::with_capacity(param_count);
    for i in 0..param_count {
        let is_null = bitmap[i / 8] & (1 << (i % 8)) != 0;
        if is_null {
            out.push(None);
            continue;
        }
        let (t, _) = types.get(i).copied().unwrap_or((MYSQL_TYPE_VAR_STRING, 0));
        let v = read_binary_value(payload, &mut p, t)?;
        out.push(Some(v));
    }
    // 尾部残余字节 = 客户端按更多参数发送（协议面谎报）——拒绝而非静默吞
    // （静默吞 = 丢参数执行错语义，Connector 场景更难排查）。
    if p != payload.len() {
        return None;
    }
    Some(out)
}

/// 二进制协议参数值（类型码 + 解出的原始值）。
#[derive(Debug, Clone, PartialEq)]
pub enum StmtParamValue {
    /// 整型（TINY/SHORT/INT24/LONG/LONGLONG/YEAR，unsigned 位在类型高字节）。
    Int(i64),
    /// 浮点（FLOAT/DOUBLE）。
    Float(f64),
    /// 字符串（VAR_STRING/STRING/BLOB 等：lenenc 字节串）。
    Bytes(Vec<u8>),
    /// DATE/DATETIME/TIMESTAMP（date 部分 + time 部分）。
    DateTime { date: (u16, u8, u8), time: (u8, u8, u8, u32) },
    /// TIME（负天数不区分，sign 在协议有但 v1 忽略——诚实注记）。
    Time { h: u32, m: u8, s: u8, micro: u32 },
}

/// 按类型码读一个二进制值（官方 "Binary Protocol Value"）。
fn read_binary_value(buf: &[u8], p: &mut usize, t: u8) -> Option<StmtParamValue> {
    let take = |p: &mut usize, n: usize| -> Option<&[u8]> {
        if buf.len() < *p + n {
            return None;
        }
        let s = &buf[*p..*p + n];
        *p += n;
        Some(s)
    };
    match t {
        MYSQL_TYPE_TINY => {
            let b = take(p, 1)?[0];
            Some(StmtParamValue::Int(b as i8 as i64))
        }
        MYSQL_TYPE_SHORT | MYSQL_TYPE_YEAR => {
            let b = take(p, 2)?;
            Some(StmtParamValue::Int(i16::from_le_bytes([b[0], b[1]]) as i64))
        }
        MYSQL_TYPE_LONG | MYSQL_TYPE_INT24 => {
            let b = take(p, 4)?;
            Some(StmtParamValue::Int(i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as i64))
        }
        MYSQL_TYPE_LONGLONG => {
            let b = take(p, 8)?;
            Some(StmtParamValue::Int(i64::from_le_bytes([
                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
            ])))
        }
        MYSQL_TYPE_FLOAT => {
            let b = take(p, 4)?;
            Some(StmtParamValue::Float(f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64))
        }
        MYSQL_TYPE_DOUBLE => {
            let b = take(p, 8)?;
            Some(StmtParamValue::Float(f64::from_le_bytes([
                b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7],
            ])))
        }
        MYSQL_TYPE_DATE | MYSQL_TYPE_DATETIME | MYSQL_TYPE_TIMESTAMP => {
            let len = take(p, 1)?[0] as usize;
            let b = take(p, len)?;
            let year = if len >= 2 { u16::from_le_bytes([b[0], b[1]]) } else { 0 };
            let (mon, day) = if len >= 4 { (b[2], b[3]) } else { (0, 0) };
            let (h, mi, s) = if len >= 7 { (b[4], b[5], b[6]) } else { (0, 0, 0) };
            let micro = if len >= 11 {
                u32::from_le_bytes([b[7], b[8], b[9], b[10]])
            } else {
                0
            };
            Some(StmtParamValue::DateTime { date: (year, mon, day), time: (h, mi, s, micro) })
        }
        MYSQL_TYPE_TIME => {
            let len = take(p, 1)?[0] as usize;
            let b = take(p, len)?;
            let h = if len >= 8 {
                u32::from_le_bytes([b[4], b[5], b[6], b[7]]) >> 8
            } else {
                0u32
            };
            let (mi, s) = if len >= 8 { (b[6], b[7]) } else { (0, 0) };
            let micro = if len >= 12 {
                u32::from_le_bytes([b[8], b[9], b[10], b[11]])
            } else {
                0u32
            };
            Some(StmtParamValue::Time { h, m: mi, s, micro })
        }
        // 其余（VAR_STRING/STRING/BLOB/JSON/NEWDECIMAL/...）一律 lenenc 字节串
        _ => {
            let v = read_lenenc_int(buf, p)?;
            let n = v as usize;
            let b = take(p, n)?.to_vec();
            Some(StmtParamValue::Bytes(b))
        }
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// 报文封帧
// ─────────────────────────────────────────────────────────────────────────────

/// 编码一个报文到 `out`（自动按 0xFFFFFF 封顶；超长 payload 由调用方分片）。
pub fn encode_packet(seq: u8, payload: &[u8], out: &mut BytesMut) {
    let len = payload.len().min(MAX_PAYLOAD);
    out.put_u8(len as u8);
    out.put_u8((len >> 8) as u8);
    out.put_u8((len >> 16) as u8);
    out.put_u8(seq);
    out.extend_from_slice(&payload[..len]);
}

/// 尝试从 `buf` 解一个完整报文；不足一个整包返回 `None`（调用方继续读）。
pub fn decode_packet(buf: &mut BytesMut) -> Option<(u8, Vec<u8>)> {
    if buf.len() < 4 {
        return None;
    }
    let len = (buf[0] as usize) | ((buf[1] as usize) << 8) | ((buf[2] as usize) << 16);
    let seq = buf[3];
    if buf.len() < 4 + len {
        return None;
    }
    buf.advance(4);
    let payload = buf.split_to(len).to_vec();
    Some((seq, payload))
}

// ─────────────────────────────────────────────────────────────────────────────
// lenenc 原语（length-encoded integer / string）
// ─────────────────────────────────────────────────────────────────────────────

/// 追加 lenenc 整数：< 251 单字节；≤ 0xFFFF 0xfc+2B；≤ 0xFFFFFF 0xfd+3B；否则 0xfe+8B。
pub fn put_lenenc_int(v: u64, out: &mut Vec<u8>) {
    if v < 251 {
        out.push(v as u8);
    } else if v <= 0xFFFF {
        out.push(0xfc);
        out.extend_from_slice(&(v as u16).to_le_bytes());
    } else if v <= 0xFF_FFFF {
        out.push(0xfd);
        out.extend_from_slice(&[v as u8, (v >> 8) as u8, (v >> 16) as u8]);
    } else {
        out.push(0xfe);
        out.extend_from_slice(&v.to_le_bytes());
    }
}

/// 追加 lenenc 字符串（lenenc 长度前缀 + 原始字节）。
pub fn put_lenenc_str(s: &[u8], out: &mut Vec<u8>) {
    put_lenenc_int(s.len() as u64, out);
    out.extend_from_slice(s);
}

/// 从 `buf[pos..]` 读 lenenc 整数，成功推进 pos。
pub fn read_lenenc_int(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let first = *buf.get(*pos)?;
    *pos += 1;
    Some(match first {
        0xfc => {
            let v = u16::from_le_bytes([*buf.get(*pos)?, *buf.get(*pos + 1)?]) as u64;
            *pos += 2;
            v
        }
        0xfd => {
            let v = (*buf.get(*pos)? as u64)
                | ((*buf.get(*pos + 1)? as u64) << 8)
                | ((*buf.get(*pos + 2)? as u64) << 16);
            *pos += 3;
            v
        }
        0xfe => {
            let mut b = [0u8; 8];
            for (i, slot) in b.iter_mut().enumerate() {
                *slot = *buf.get(*pos + i)?;
            }
            *pos += 8;
            u64::from_le_bytes(b)
        }
        v => v as u64,
    })
}

/// 从 `buf[pos..]` 读 NUL 结尾 C 串（不含 NUL），成功推进 pos。
fn read_cstr(buf: &[u8], pos: &mut usize) -> Option<String> {
    let start = *pos;
    let end = buf[*pos..].iter().position(|&b| b == 0)? + start;
    *pos = end + 1;
    Some(String::from_utf8_lossy(&buf[start..end]).into_owned())
}

// ─────────────────────────────────────────────────────────────────────────────
// HandshakeResponse41 解析（认证面：用户名 + native_password 回复）
// ─────────────────────────────────────────────────────────────────────────────

/// 客户端 HandshakeResponse41（PROTOCOL_41 形态）。
#[derive(Debug, Clone)]
pub struct HandshakeResponse {
    pub capabilities: u32,
    pub username: String,
    /// native_password 回复（20B scramble；空密码为空）。
    pub auth_reply: Vec<u8>,
    pub database: Option<String>,
    pub plugin: Option<String>,
}

/// 解析 HandshakeResponse41。
///
/// 布局（实测 mysql 8.0 客户端/MITM 抓包校准）：caps(int<4>，[0..4]) +
/// max_packet(4) + charset(1) + reserved(23) + username(NUL) + auth-reply
///（LENENC: lenenc；SECURE_CONNECTION: 1B len + bytes；否则 NUL 串）+
/// [database NUL] + [plugin NUL] + [connect-attrs...]。
/// ⚠️ caps_hi 紧跟 caps_lo（合占 [0..4]），不在 offset 30——SSLRequest 同构
///（仅 32B 前缀）由调用方先行判定。
pub fn parse_handshake_response(p: &[u8]) -> Result<HandshakeResponse, String> {
    if p.len() < 32 {
        return Err("handshake response too short".into());
    }
    let capabilities = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
    if capabilities & CLIENT_PROTOCOL_41 == 0 {
        return Err("client without CLIENT_PROTOCOL_41 not supported".into());
    }
    let mut pos = 32usize;
    let username = read_cstr(p, &mut pos).ok_or("username missing")?;

    // auth-reply 三形态按能力位判别（LENENC > SECURE_CONNECTION > NUL 串）
    let auth_reply = if capabilities & CLIENT_PLUGIN_AUTH_LENENC != 0 {
        let mut q = pos;
        let n = read_lenenc_int(p, &mut q).ok_or("lenenc auth length missing")? as usize;
        let end = q + n;
        if end > p.len() {
            return Err("auth reply overflow".into());
        }
        pos = end;
        p[q..end].to_vec()
    } else if capabilities & CLIENT_SECURE_CONNECTION != 0 {
        let n = *p.get(pos).ok_or("auth length missing")? as usize;
        pos += 1;
        let end = pos + n;
        if end > p.len() {
            return Err("auth reply overflow".into());
        }
        let reply = p[pos..end].to_vec();
        pos = end;
        reply
    } else {
        read_cstr(p, &mut pos)
            .ok_or("auth reply missing")?
            .into_bytes()
    };

    let database = if capabilities & CLIENT_CONNECT_WITH_DB != 0 {
        Some(read_cstr(p, &mut pos).ok_or("database missing")?)
    } else {
        None
    };
    let plugin = if capabilities & CLIENT_PLUGIN_AUTH != 0 {
        Some(read_cstr(p, &mut pos).ok_or("auth plugin name missing")?)
    } else {
        None
    };
    Ok(HandshakeResponse {
        capabilities,
        username,
        auth_reply,
        database,
        plugin,
    })
}

// ─────────────────────────────────────────────────────────────────────────────
// 应答包编码（OK / ERR / EOF / 列定义 / 文本行 / prepared statement 应答）
// ─────────────────────────────────────────────────────────────────────────────

/// COM_STMT_PREPARE 应答头：INTERMEDIATE 包（stmt-id/列数/参数数 +
/// 保留字节 + warning 数）。
pub fn prepare_ok_packet(stmt_id: u32, col_count: u16, param_count: u16) -> Vec<u8> {
    let mut p = Vec::with_capacity(16);
    p.push(0x00); // INTERMEDIATE OK 头
    p.extend_from_slice(&stmt_id.to_le_bytes());
    p.extend_from_slice(&col_count.to_le_bytes());
    p.extend_from_slice(&param_count.to_le_bytes());
    p.push(0x00); // fillter（保留字节）
    p.extend_from_slice(&0u16.to_le_bytes()); // warning count
    p
}

/// COM_STMT_PREPARE 应答的参数定义包（官方协议同为 ColumnDefinition41）。
pub fn param_definition_packet() -> Vec<u8> {
    column_definition(&ColMeta {
        name: "?".into(),
        col_type: MYSQL_TYPE_VAR_STRING,
        charset: 63, // binary——参数类型由客户端在 EXECUTE 时自报
        col_len: 0,
        flags: 0x80, // BINARY_FLAG
        decimals: 0,
    })
}

/// 二进制结果集行包（COM_STMT_EXECUTE 应答）：NULL 位图 + lenenc 值区。
/// v1 列类型恒 VAR_STRING（与文本协议行同源文本化），客户端按 prepare
/// 应答列类型消费——类型语义留二期后续（官方 Binary Resultset）。
pub fn binary_row(values: &[Option<Vec<u8>>]) -> Vec<u8> {
    let mut p = vec![0u8]; // row 头（保留 0x00）
    let bitmap_len = values.len().div_ceil(8);
    let mut bitmap = vec![0u8; bitmap_len];
    for (i, v) in values.iter().enumerate() {
        if v.is_none() {
            bitmap[i / 8] |= 1 << (i % 8);
        }
    }
    p.extend_from_slice(&bitmap);
    for v in values.iter().flatten() {
        put_lenenc_str(v, &mut p);
    }
    p
}

/// OK 包：0x00 + affected(lenenc) + insert_id(lenenc) + status(2) + warnings(2)。
pub fn ok_packet(affected: u64, insert_id: u64, status: u16) -> Vec<u8> {
    let mut p = Vec::with_capacity(16);
    p.push(0x00);
    put_lenenc_int(affected, &mut p);
    put_lenenc_int(insert_id, &mut p);
    p.extend_from_slice(&status.to_le_bytes());
    p.extend_from_slice(&0u16.to_le_bytes()); // warnings
    p
}

/// ERR 包：0xff + code(2) + '#' + sqlstate(5) + message。
pub fn err_packet(code: u16, sqlstate: &str, msg: &str) -> Vec<u8> {
    let mut p = Vec::with_capacity(9 + msg.len());
    p.push(0xff);
    p.extend_from_slice(&code.to_le_bytes());
    p.push(b'#');
    let st: String = sqlstate.chars().take(5).collect();
    for b in st.bytes().chain(std::iter::repeat(b'0')).take(5) {
        p.push(b);
    }
    p.extend_from_slice(msg.as_bytes());
    p
}

/// EOF 包（PROTOCOL_41）：0xfe + warnings(2) + status(2)。
pub fn eof_packet(status: u16) -> Vec<u8> {
    let mut p = Vec::with_capacity(5);
    p.push(0xfe);
    p.extend_from_slice(&0u16.to_le_bytes()); // warnings
    p.extend_from_slice(&status.to_le_bytes());
    p
}

/// 结果集终结包：经典 EOF；客户端单方面宣告 DEPRECATE_EOF 时用 0xFE 头 OK 形态
///（服务端不宣告该能力位，常规客户端恒走 EOF 分支——两态都实现是防畸形客户端）。
pub fn resultset_terminator(deprecate_eof: bool, status: u16) -> Vec<u8> {
    if !deprecate_eof {
        return eof_packet(status);
    }
    let mut p = Vec::with_capacity(12);
    p.push(0xfe); // OK 包 0xFE 头（DEPRECATE_EOF 形态）
    put_lenenc_int(0, &mut p);
    put_lenenc_int(0, &mut p);
    p.extend_from_slice(&status.to_le_bytes());
    p.extend_from_slice(&0u16.to_le_bytes());
    p
}

/// 列元数据（Arrow 侧映射产物）。
#[derive(Debug, Clone)]
pub struct ColMeta {
    pub name: String,
    pub col_type: u8,
    pub charset: u16,
    pub col_len: u32,
    pub flags: u16,
    pub decimals: u8,
}

impl ColMeta {
    pub fn text(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            col_type: MYSQL_TYPE_VAR_STRING,
            charset: CHARSET_UTF8,
            col_len: 1024,
            flags: 0,
            decimals: 0,
        }
    }
}

/// ColumnDefinition41 包（结果集元数据面）。
pub fn column_definition(col: &ColMeta) -> Vec<u8> {
    let mut p = Vec::with_capacity(64);
    put_lenenc_str(b"def", &mut p); // catalog
    put_lenenc_str(b"", &mut p); // schema
    put_lenenc_str(b"", &mut p); // table（别名）
    put_lenenc_str(b"", &mut p); // org_table
    put_lenenc_str(col.name.as_bytes(), &mut p); // name
    put_lenenc_str(col.name.as_bytes(), &mut p); // org_name
    put_lenenc_int(0x0c, &mut p); // 固定字段区长度
    p.extend_from_slice(&col.charset.to_le_bytes());
    p.extend_from_slice(&col.col_len.to_le_bytes());
    p.push(col.col_type);
    p.extend_from_slice(&col.flags.to_le_bytes());
    p.push(col.decimals);
    p.extend_from_slice(&[0x00, 0x00]); // filler
    p
}

/// 文本行包：每列 lenenc 字符串；NULL → 0xFB。
pub fn resultset_row(cells: &[Option<String>]) -> Vec<u8> {
    let mut p = Vec::with_capacity(32);
    for cell in cells {
        match cell {
            Some(v) => put_lenenc_str(v.as_bytes(), &mut p),
            None => p.push(0xfb),
        }
    }
    p
}

/// COM_STMT_EXECUTE 的**二进制结果行**（BATCH-111 建，BATCH-121 类型保真）。
///
/// 布局（MySQL 官方 Binary Protocol Resultset Row）：
/// `0x00` 头 + NULL 位图（长度 `(ncols + 7 + 2) / 8`，第 i 列对应位 i+2）
/// + 非 NULL 列的**按列声明类型**编码值。
///
/// BATCH-121 前：值区一律 lenenc 字符串，而列定义自 BATCH-107 起已按 Arrow
/// 类型声明 LONGLONG/DOUBLE/DATETIME 等具体类型码——真实驱动按声明类型
/// 定长解码（LONGLONG=8B），对 lenenc 串直接错位读垃圾。现值区由 exec 层
/// 预编码（`Cell.bin`，与列声明同源函数族产出）；`Cell::bin == None` 的列
/// 声明为字符串族，按 lenenc 字符串编码文本——声明与编码不再可能错位。
pub(crate) fn binary_resultset_row(cells: &[crate::exec::Cell]) -> Vec<u8> {
    let mut p = Vec::with_capacity(32);
    p.push(0x00); // binary row header
    let bitmap_len = (cells.len() + 7 + 2) / 8;
    let mut bitmap = vec![0u8; bitmap_len];
    for (i, cell) in cells.iter().enumerate() {
        if cell.text.is_none() {
            let bit = i + 2;
            bitmap[bit / 8] |= 1 << (bit % 8);
        }
    }
    p.extend_from_slice(&bitmap);
    for cell in cells {
        if let Some(v) = &cell.text {
            match &cell.bin {
                Some(bin) => p.extend_from_slice(bin),
                None => put_lenenc_str(v.as_bytes(), &mut p),
            }
        }
    }
    p
}

/// AuthSwitchRequest：0xfe + 插件名 NUL + 盐（native_password 20B）。
pub fn auth_switch_request(salt: &[u8]) -> Vec<u8> {
    let mut p = Vec::with_capacity(1 + AUTH_PLUGIN_NAME.len() + 1 + salt.len());
    p.push(0xfe);
    p.extend_from_slice(AUTH_PLUGIN_NAME.as_bytes());
    p.push(0x00);
    p.extend_from_slice(salt);
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_query_packet() {
        let mut buf = BytesMut::new();
        encode_packet(0, &[0x03, b'S', b'E', b'L', 0], &mut buf);
        let (seq, payload) = decode_packet(&mut buf).unwrap();
        assert_eq!(seq, 0);
        assert_eq!(parse_com(&payload), Com::Query("SEL".to_string()));
        assert!(buf.is_empty());
    }

    #[test]
    fn ping_quit_initdb_statistics_fieldlist() {
        assert_eq!(parse_com(&[0x0e]), Com::Ping);
        assert_eq!(parse_com(&[0x01]), Com::Quit);
        assert_eq!(parse_com(&[0x02, b'd', b'b', 0]), Com::InitDb("db".into()));
        assert_eq!(parse_com(&[0x09]), Com::Statistics);
        assert_eq!(parse_com(&[0x04]), Com::FieldList);
        assert_eq!(parse_com(&[0x99]), Com::Unknown(0x99));
    }

    #[test]
    fn lenenc_int_roundtrip() {
        for v in [0u64, 250, 251, 65535, 65536, 0xFF_FFFF, 0x1_0000_0000] {
            let mut buf = Vec::new();
            put_lenenc_int(v, &mut buf);
            let mut pos = 0usize;
            assert_eq!(read_lenenc_int(&buf, &mut pos), Some(v));
            assert_eq!(pos, buf.len());
        }
    }

    #[test]
    fn lenenc_str_and_cstr() {
        // read_cstr 消费的是裸 C 串（握手 username/db/plugin 面），与 lenenc 无关
        let buf = b"hello\0\0";
        let mut pos = 0usize;
        assert_eq!(read_cstr(buf, &mut pos).as_deref(), Some("hello"));
        // 第二个 NUL → 空 C 串（pos 推进到末尾）
        assert_eq!(read_cstr(buf, &mut pos).as_deref(), Some(""));
        assert_eq!(pos, buf.len());
    }

    #[test]
    fn ok_err_eof_shapes() {
        let ok = ok_packet(3, 0, SERVER_STATUS_AUTOCOMMIT);
        assert_eq!(ok[0], 0x00);
        assert_eq!(ok[1], 3); // lenenc 单字节
        assert_eq!(ok[2], 0); // last_insert_id lenenc
        assert_eq!(&ok[3..5], &2u16.to_le_bytes()); // status flags
        assert_eq!(&ok[5..7], &0u16.to_le_bytes()); // warnings
        let err = err_packet(1064, "42000", "syntax");
        assert_eq!(err[0], 0xff);
        assert_eq!(&err[1..3], &1064u16.to_le_bytes());
        assert_eq!(err[3], b'#');
        assert_eq!(&err[4..9], b"42000");
        assert_eq!(&err[9..], b"syntax");
        let eof = eof_packet(SERVER_STATUS_AUTOCOMMIT);
        assert_eq!(eof[0], 0xfe);
        assert_eq!(eof.len(), 5);
        // DEPRECATE_EOF 终结包：0xFE 头 OK 形态（affected/insert_id/status/warnings）
        let deprec = resultset_terminator(true, SERVER_STATUS_AUTOCOMMIT);
        assert_eq!(deprec[0], 0xfe);
        assert_eq!(deprec[1], 0); // affected lenenc
        assert_eq!(deprec[2], 0); // insert_id lenenc
        assert_eq!(&deprec[3..5], &2u16.to_le_bytes()); // status
    }

    #[test]
    fn handshake_response_secure_connection() {
        // caps = PROTOCOL_41 | SECURE_CONNECTION | CONNECT_WITH_DB | PLUGIN_AUTH
        let caps = CLIENT_PROTOCOL_41 | CLIENT_SECURE_CONNECTION | CLIENT_CONNECT_WITH_DB | CLIENT_PLUGIN_AUTH;
        let mut p = Vec::new();
        // caps 是 int<4>（[0..4]，caps_hi 紧跟 caps_lo——实测 mysql 8.0 客户端布局）
        p.extend_from_slice(&caps.to_le_bytes());
        p.extend_from_slice(&0x0100_0000u32.to_le_bytes()); // max packet 16MB
        p.push(45); // charset
        p.extend_from_slice(&[0u8; 23]);
        p.extend_from_slice(b"root\0");
        p.push(20); // auth reply len
        p.extend_from_slice(&[7u8; 20]);
        p.extend_from_slice(b"mydb\0");
        p.extend_from_slice(b"mysql_native_password\0");
        let r = parse_handshake_response(&p).unwrap();
        assert_eq!(r.username, "root");
        assert_eq!(r.auth_reply, vec![7u8; 20]);
        assert_eq!(r.database.as_deref(), Some("mydb"));
        assert_eq!(r.plugin.as_deref(), Some("mysql_native_password"));
    }

    #[test]
    fn handshake_response_no_protocol41_rejected() {
        let mut p = vec![0u8; 32];
        p.extend_from_slice(b"root\0");
        assert!(parse_handshake_response(&p).is_err());
    }

    #[test]
    fn column_definition_and_row() {
        let cd = column_definition(&ColMeta::text("c1"));
        // catalog "def" = lenenc(3) + 3 字节
        assert_eq!(cd[0], 3);
        assert_eq!(&cd[1..4], b"def");
        let row = resultset_row(&[Some("a".into()), None]);
        assert_eq!(row, vec![1, b'a', 0xfb]);
    }

    /// BATCH-121：二进制行按列声明类型编码——数值列定长小端、字符串列
    /// lenenc、NULL 位图偏移 i+2。真实驱动按列定义解码，错位即读垃圾。
    #[test]
    fn binary_resultset_row_typed_values() {
        use crate::exec::Cell;
        let cells = vec![
            Cell::binary(Some("42".into()), binary_encode_i64(42)), // LONGLONG
            Cell::binary(Some("2.5".into()), binary_encode_f64(2.5)), // DOUBLE
            Cell::text_cell(Some("hi".into())),                     // VAR_STRING → lenenc
            Cell::text_cell(None),                                  // NULL
            Cell::binary(
                Some("2026-10-22".into()),
                binary_encode_datetime(2026, 10, 22, 0, 0, 0, 0),
            ), // DATETIME 零时刻 → 7B 截断
        ];
        let row = binary_resultset_row(&cells);
        assert_eq!(row[0], 0x00); // binary row header
        let bitmap_len = (cells.len() + 7 + 2) / 8;
        let bitmap = &row[1..1 + bitmap_len];
        assert_eq!(bitmap_len, 1);
        assert_eq!(bitmap[0], 1 << (3 + 2)); // 仅第 3 列 NULL（位 i+2）
        let mut p = 1 + bitmap_len;
        // LONGLONG：定长 8B 小端
        assert_eq!(&row[p..p + 8], &42i64.to_le_bytes());
        p += 8;
        // DOUBLE：定长 8B 小端
        assert_eq!(&row[p..p + 8], &2.5f64.to_le_bytes());
        p += 8;
        // VAR_STRING：lenenc 串
        assert_eq!(row[p], 2);
        assert_eq!(&row[p + 1..p + 3], b"hi");
        p += 3;
        // NULL 列无值区；DATETIME 零时刻：7 = 2B 年 + 月 + 日 + 时分秒
        assert_eq!(row[p], 7);
        assert_eq!(&row[p + 1..p + 3], &2026u16.to_le_bytes());
        assert_eq!(&row[p + 3..p + 8], &[10, 22, 0, 0, 0]);
        assert_eq!(p + 8, row.len());
    }

    /// epoch days → civil 日期回环（civil_from_days 标准验证点）在
    /// exec.rs 测试模块（`days_to_ymd_known_dates`）；此处只测 protocol 面。
    #[test]
    fn binary_temporal_encoders() {
        let dt = binary_encode_datetime(2026, 10, 22, 8, 30, 5, 123_456);
        assert_eq!(dt[0], 11);
        assert_eq!(&dt[1..3], &2026u16.to_le_bytes());
        assert_eq!(&dt[3..8], &[10, 22, 8, 30, 5]);
        assert_eq!(&dt[8..12], &123_456u32.to_le_bytes());
        let d = binary_encode_date((2026, 10, 22));
        assert_eq!(d, vec![3, 0xEA, 0x07, 10, 22]);
        // len(8) + sign(0) + days(4B LE) + h + m + s = 9 字节总量
        let t = binary_encode_time(9, 15, 0, 0);
        assert_eq!(t, vec![8, 0, 0, 0, 0, 0, 9, 15, 0]);
        let tus = binary_encode_time(9, 15, 2, 500_000);
        assert_eq!(tus.len(), 13); // len + sign + days(4) + h + m + s + µs(4)
        assert_eq!(tus[0], 12);
        assert_eq!(&tus[9..13], &500_000u32.to_le_bytes());
    }
}
