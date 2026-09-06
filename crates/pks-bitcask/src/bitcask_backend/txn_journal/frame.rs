//! txn_journal 帧编解码辅助（自 txn_journal.rs 平移，第二十拆）。

use std::io::{self, Read};

use super::{FRAME_MAGIC, WalOp};

/// 序列化 Undo payload：`[snapshot_key_len(u16)][snapshot_key][old_bytes_len(u32)][old_bytes]`。
pub(super) fn encode_undo_payload(snapshot_key: &str, old_bytes: &[u8]) -> Vec<u8> {
    let sk = snapshot_key.as_bytes();
    let mut p = Vec::with_capacity(2 + sk.len() + 4 + old_bytes.len());
    p.extend_from_slice(&(sk.len() as u16).to_le_bytes());
    p.extend_from_slice(sk);
    p.extend_from_slice(&(old_bytes.len() as u32).to_le_bytes());
    p.extend_from_slice(old_bytes);
    p
}

/// 反序列化 Undo payload。
pub(super) fn decode_undo_payload(payload: &[u8]) -> Option<(String, Vec<u8>)> {
    if payload.len() < 2 {
        return None;
    }
    let sk_len = u16::from_le_bytes([payload[0], payload[1]]) as usize;
    if payload.len() < 2 + sk_len + 4 {
        return None;
    }
    let snapshot_key = String::from_utf8_lossy(&payload[2..2 + sk_len]).into_owned();
    let ob_len = u32::from_le_bytes([
        payload[2 + sk_len],
        payload[3 + sk_len],
        payload[4 + sk_len],
        payload[5 + sk_len],
    ]) as usize;
    if payload.len() < 2 + sk_len + 4 + ob_len {
        return None;
    }
    let old_bytes = payload[2 + sk_len + 4..2 + sk_len + 4 + ob_len].to_vec();
    Some((snapshot_key, old_bytes))
}

/// 编码完整帧（含 magic + op + txn_id + payload + crc32）。
pub(super) fn encode_frame(op: WalOp, txn_id: &str, payload: &[u8]) -> Vec<u8> {
    let txn_bytes = txn_id.as_bytes();
    let mut frame = Vec::with_capacity(1 + 1 + 2 + txn_bytes.len() + payload.len() + 4);
    frame.push(FRAME_MAGIC);
    frame.push(op as u8);
    frame.extend_from_slice(&(txn_bytes.len() as u16).to_le_bytes());
    frame.extend_from_slice(txn_bytes);
    frame.extend_from_slice(payload);
    let crc = crc32fast::hash(&frame);
    frame.extend_from_slice(&crc.to_le_bytes());
    frame
}

/// 回放错误类型。
pub(crate) enum ReplayError {
    /// 正常 EOF（文件读完）。
    Eof,
    /// 帧损坏 / 截断（尾部撕裂写入）。
    Corrupt(String),
    /// CR-2026-09-06-C2b：IO 级错误（权限/磁盘故障等，非 EOF 也非格式问题）。
    /// 必须与 Corrupt 区分：Corrupt 在文件尾部 = 撕裂写入，安全截断继续；
    /// Io 错误意味着日志可能整体不可读，截断会静默丢弃全部 undo 信息——
    /// 上抛让 open 拒绝脏启动（replay_error 路径）。
    Io(String),
}

/// CR-2026-09-06-C2b：把 io::Error 按 kind 分类（EOF / IO 错误）。
/// 仅 UnexpectedEof 是"读完了"；其余 IO 错误一律 Io（上抛）。
pub(super) fn map_io_err(e: io::Error) -> ReplayError {
    if e.kind() == std::io::ErrorKind::UnexpectedEof {
        ReplayError::Eof
    } else {
        ReplayError::Io(format!("io error during replay: {e}"))
    }
}

/// 读取恰好 1 字节，EOF 视为正常结束。
pub(super) fn read_exact_or_eof(
    file: &mut std::fs::File,
    buf: &mut [u8; 1],
) -> Result<(), ReplayError> {
    file.read_exact(buf).map_err(map_io_err)
}
