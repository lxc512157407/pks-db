use crate::distributed::types::NodeId;
use std::fs::File;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

// ────────────────────────────────────────────────────────────────────────────────
// Raft 状态持久化（不变）
// ────────────────────────────────────────────────────────────────────────────────

/// Raft 状态持久化
///
/// 存储 `(current_term, voted_for)`。
pub struct RaftStateStore {
    path: PathBuf,
}

impl RaftStateStore {
    /// 打开或创建状态文件
    pub fn open(dir: &Path) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join("raft_state.dat");
        Ok(Self { path })
    }

    /// 打开指定 shard 的状态文件（Multi-Raft：每个 shard 独立任期/投票记录）。
    ///
    /// shard_id=0 用 `raft_state.dat`；shard_id>0 用 `raft_state_{shard_id}.dat`。
    pub fn open_for_shard(
        dir: &Path,
        shard_id: crate::distributed::shard_router::ShardId,
    ) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let fname = if shard_id.0 == 0 {
            "raft_state.dat".to_string()
        } else {
            format!("raft_state_{}.dat", shard_id.0)
        };
        Ok(Self {
            path: dir.join(fname),
        })
    }

    /// 持久化状态
    ///
    /// 格式：[current_term: u64 LE] [voted_for: u64 LE] = 16 字节
    pub fn save(&self, current_term: u64, voted_for: Option<NodeId>) -> io::Result<()> {
        let mut buf = [0u8; 16];
        buf[0..8].copy_from_slice(&current_term.to_le_bytes());
        let voted_id = voted_for.map(|v| v.0).unwrap_or(0);
        buf[8..16].copy_from_slice(&voted_id.to_le_bytes());

        let mut file = File::create(&self.path)?;
        file.write_all(&buf)?;
        file.sync_all()?;
        Ok(())
    }

    /// 读取持久化状态
    pub fn load(&self) -> io::Result<(u64, Option<NodeId>)> {
        if !self.path.exists() {
            return Ok((0, None));
        }

        let mut file = File::open(&self.path)?;
        let mut buf = [0u8; 16];
        match file.read_exact(&mut buf) {
            Ok(()) => {
                let term = u64::from_le_bytes([
                    buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7],
                ]);
                let voted_id = u64::from_le_bytes([
                    buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15],
                ]);
                let voted_for = if voted_id == 0 {
                    None
                } else {
                    Some(NodeId(voted_id))
                };
                Ok((term, voted_for))
            }
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok((0, None)),
            Err(e) => Err(e),
        }
    }
}
