//! MySQL 文本协议封帧与 COM 解析（一期：文本协议 COM_QUERY）。
//!
//! 报文格式（MySQL Client/Server Protocol）：3 字节小端长度（≤ 0x00FFFFFF）+
//! 1 字节序列号 + payload。详见 MySQL 官方协议文档 "Basic Blocks"。

use bytes::{Buf, BufMut, BytesMut};

/// payload 长度上限（3 字节）。一期查询通常为单包，超长按分片处理。
pub const MAX_PAYLOAD: usize = 0x00FF_FFFF;

/// 编码一个报文到 `out`（自动按 0xFFFFFF 封顶；一期调用方保证单包）。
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

/// COM 命令（一期只接文本协议子集）。
#[derive(Debug, PartialEq, Eq)]
pub enum Com {
    Query(String),
    Ping,
    Quit,
    Unknown(u8),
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
        c => Com::Unknown(c),
    }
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
    fn ping_and_quit() {
        assert_eq!(parse_com(&[0x0e]), Com::Ping);
        assert_eq!(parse_com(&[0x01]), Com::Quit);
        assert_eq!(parse_com(&[0x99]), Com::Unknown(0x99));
    }
}
