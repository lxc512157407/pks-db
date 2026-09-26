//! WAL 回放与帧读取（启动恢复面），自 mod.rs 1:1 下沉。

use std::collections::HashMap;
use std::io::{Read, Seek};
use std::path::Path;

use super::{FRAME_MAGIC, TxnJournal, TxnRecord, UndoEntry, WalOp};
use super::frame::{ReplayError, decode_undo_payload, read_exact_or_eof};

impl TxnJournal {

    /// 回放 WAL 文件，重建内存镜像。
    ///
    /// 返回 (records, wal_size)。records 仅含有 Begin 但无 Commit/Rollback 的事务。
    /// 遇到 corrupt/truncated 帧 → 停止回放（尾部撕裂写入安全截断）。
    pub(crate) fn replay(path: &Path) -> std::io::Result<(HashMap<String, TxnRecord>, u64)> {
        let mut file = match std::fs::File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok((HashMap::new(), 0));
            }
            Err(e) => return Err(e),
        };

        let _file_size = file.metadata().map(|m| m.len()).unwrap_or(0);
        let mut records: HashMap<String, TxnRecord> = HashMap::new();
        let mut valid_bytes = 0u64;

        loop {
            let pos_before = file.stream_position()?;
            match Self::read_frame(&mut file) {
                Ok((op, txn_id, payload)) => {
                    match op {
                        WalOp::Begin => {
                            records.entry(txn_id.clone()).or_insert_with(|| TxnRecord {
                                txn_id,
                                undo: Vec::new(),
                            });
                        }
                        WalOp::Undo => {
                            if let Some(rec) = records.get_mut(&txn_id)
                                && let Some((snapshot_key, old_bytes)) =
                                    decode_undo_payload(&payload)
                            {
                                // dedup：保留首次旧值
                                if !rec.undo.iter().any(|e| e.snapshot_key == snapshot_key) {
                                    rec.undo.push(UndoEntry {
                                        snapshot_key,
                                        old_bytes,
                                    });
                                }
                            }
                        }
                        WalOp::Commit | WalOp::Rollback => {
                            records.remove(&txn_id);
                        }
                    }
                    valid_bytes = file.stream_position()?;
                }
                Err(ReplayError::Eof) => break,
                Err(ReplayError::Corrupt(msg)) => {
                    // 尾部撕裂写入：截断到最后有效帧位置
                    tracing::warn!(
                        path = %path.display(),
                        pos = pos_before,
                        reason = %msg,
                        "WAL replay hit a corrupt/truncated frame; truncating to the last valid position"
                    );
                    let _ = file.set_len(valid_bytes);
                    break;
                }
                // CR-2026-09-06-C2b：IO 级错误（权限/磁盘故障）不做截断——
                // 截断 = 静默丢弃其后全部 undo 信息。上抛给 open 的 replay_error
                // 路径，拒绝脏启动。文件位置非 EOF 也非格式问题，只有真 IO 错误
                // 会走到这里。
                Err(ReplayError::Io(msg)) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::Other,
                        format!("txn_journal WAL read IO error at offset {pos_before}: {msg}"),
                    ));
                }
            }
        }

        Ok((records, valid_bytes))
    }

    /// 读取单帧。返回 (op, txn_id, payload)。
    fn read_frame(file: &mut std::fs::File) -> Result<(WalOp, String, Vec<u8>), ReplayError> {
        // magic
        let mut buf = [0u8; 1];
        file.read_exact(&mut buf).map_err(super::frame::map_io_err)?;
        if buf[0] != FRAME_MAGIC {
            return Err(ReplayError::Corrupt(format!(
                "magic mismatch: 0x{:02X} ≠ 0x{:02X}",
                buf[0], FRAME_MAGIC
            )));
        }

        // op
        read_exact_or_eof(file, &mut buf)?;
        let op = WalOp::from_u8(buf[0])
            .ok_or_else(|| ReplayError::Corrupt(format!("unknown op: {}", buf[0])))?;

        // txn_id_len
        let mut len_buf = [0u8; 2];
        file.read_exact(&mut len_buf).map_err(super::frame::map_io_err)?;
        let txn_id_len = u16::from_le_bytes(len_buf) as usize;

        // txn_id
        let mut txn_id_buf = vec![0u8; txn_id_len];
        file.read_exact(&mut txn_id_buf).map_err(|e| {
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                ReplayError::Corrupt("txn_id truncated".into())
            } else {
                ReplayError::Io(format!("failed to read txn_id: {e}"))
            }
        })?;
        let txn_id = String::from_utf8_lossy(&txn_id_buf).into_owned();

        // payload_len: 取决于 op
        let payload = match op {
            WalOp::Begin | WalOp::Commit | WalOp::Rollback => Vec::new(),
            WalOp::Undo => {
                // Undo payload 格式：[snapshot_key_len(u16)][snapshot_key][old_bytes_len(u32)][old_bytes]
                // 读 snapshot_key_len
                let mut sk_len_buf = [0u8; 2];
                file.read_exact(&mut sk_len_buf).map_err(|e| {
                    if e.kind() == std::io::ErrorKind::UnexpectedEof {
                        ReplayError::Corrupt("undo payload snapshot_key_len truncated".into())
                    } else {
                        ReplayError::Io(format!("failed to read sk_len: {e}"))
                    }
                })?;
                let sk_len = u16::from_le_bytes(sk_len_buf) as usize;

                // 读 snapshot_key + old_bytes_len(4) + old_bytes
                let rest_len = sk_len + 4;
                let mut rest = vec![0u8; rest_len];
                file.read_exact(&mut rest).map_err(|e| {
                    if e.kind() == std::io::ErrorKind::UnexpectedEof {
                        ReplayError::Corrupt("undo payload body truncated".into())
                    } else {
                        ReplayError::Io(format!("failed to read undo body: {e}"))
                    }
                })?;

                let old_bytes_len = u32::from_le_bytes([
                    rest[sk_len],
                    rest[sk_len + 1],
                    rest[sk_len + 2],
                    rest[sk_len + 3],
                ]) as usize;

                // 读 old_bytes
                let mut old_bytes = vec![0u8; old_bytes_len];
                file.read_exact(&mut old_bytes).map_err(|e| {
                    if e.kind() == std::io::ErrorKind::UnexpectedEof {
                        ReplayError::Corrupt("undo old_bytes truncated".into())
                    } else {
                        ReplayError::Io(format!("failed to read old_bytes: {e}"))
                    }
                })?;

                // 组装 payload（保持原始二进制，供 decode_undo_payload 解码）
                let mut p = Vec::with_capacity(2 + sk_len + 4 + old_bytes_len);
                p.extend_from_slice(&sk_len_buf);
                p.extend_from_slice(&rest[..sk_len]);
                p.extend_from_slice(&rest[sk_len..]);
                p.extend_from_slice(&old_bytes);
                p
            }
        };

        // crc32
        let mut crc_buf = [0u8; 4];
        file.read_exact(&mut crc_buf).map_err(|e| {
            if e.kind() == std::io::ErrorKind::UnexpectedEof {
                ReplayError::Corrupt("crc32 truncated".into())
            } else {
                ReplayError::Io(format!("failed to read crc32: {e}"))
            }
        })?;
        let expected_crc = u32::from_le_bytes(crc_buf);

        // 校验 CRC：覆盖 magic..payload_end
        let mut hasher = crc32fast::Hasher::new();
        hasher.update(&[FRAME_MAGIC, op as u8]);
        hasher.update(&len_buf);
        hasher.update(&txn_id_buf);
        if !payload.is_empty() {
            hasher.update(&payload);
        }
        let actual_crc = hasher.finalize();

        if actual_crc != expected_crc {
            return Err(ReplayError::Corrupt(format!(
                "CRC mismatch: computed 0x{:08X} ≠ in-frame value 0x{:08X}",
                actual_crc, expected_crc
            )));
        }

        Ok((op, txn_id, payload))
    }
}
