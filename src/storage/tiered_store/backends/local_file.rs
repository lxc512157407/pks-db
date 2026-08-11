//! LocalFileBlockPersistence — 冷层块落到本地盘
//!
//! 每个 WarmBlock 按 `{data_dir}/cold/{table}/{block_idx}.blk` 存储，
//! 内容为 postcard 序列化的 WarmBlock bytes。
//!
//! 这是**默认后端**：单机模式下默认激活，消除此前"本地模式 block_persistence=None"
//! 的死路径（此前 Warm→Cold 淘汰在无后端时静默丢数据，靠 maybe_rebalance 的
//! `persistence.is_some()` 守卫兜底，但等于本地模式永远不淘汰、内存只增不减）。
//!
//! handle = 文件相对路径（`{table}/{block_idx}.blk`）的 bytes，opaque to caller。
//!
//! ## 与整表 .pax checkpoint 的关系
//!
//! - 整表 `.pax`（`flush_table_to_file`）：baseline snapshot，覆盖全表
//! - 块级 `LocalFileBlockPersistence`（本文件）：Warm 预算溢出时的逐块 evict
//!
//! 两者并行共存：.pax 是基线，块级冷存是"未进基线的增量"。重启时先 load .pax 基线，
//! 再由 WAL replay 补增量——块级冷存不参与重启恢复（块在重启后被当作 evicted，
//! 按需从本地盘读回，见 `ensure_block_hot` 的 cold recovery 路径）。

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::RwLock;
use postcard::{from_bytes, to_allocvec};

use crate::storage::tiered_store::{BlockHandle, BlockPersistence, WarmBlock};

/// 表名安全化：仅允许 [A-Za-z0-9_]，防路径遍历。
/// 表名本身已在 `validate_table_name` 校验，此处 defense-in-depth。
fn sanitize_table(table: &str) -> String {
    table
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// 本地盘块级冷层后端。
pub struct LocalFileBlockPersistence {
    /// 冷层根目录（通常 = PaxBackend.data_dir.join("cold")）
    cold_dir: PathBuf,
    /// (table, block_idx) → 相对路径，避免重复拼路径 + 快速删除
    index: RwLock<std::collections::HashMap<(String, usize), PathBuf>>,
}

impl LocalFileBlockPersistence {
    /// 用 `cold_dir` 作为冷层根目录构造后端。会自动创建该目录。
    pub fn new(cold_dir: impl AsRef<Path>) -> std::io::Result<Self> {
        let cold_dir = cold_dir.as_ref().to_path_buf();
        fs::create_dir_all(&cold_dir)?;
        Ok(Self {
            cold_dir,
            index: RwLock::new(std::collections::HashMap::new()),
        })
    }

    /// 从 PaxBackend.data_dir 派生：`{data_dir}/cold`。
    /// 空数据目录（纯内存模式）返回 None——纯内存无持久化必要。
    pub fn from_data_dir(data_dir: &Path) -> Option<std::io::Result<Self>> {
        if data_dir.as_os_str().is_empty() {
            return None;
        }
        Some(Self::new(data_dir.join("cold")))
    }

    fn block_path(&self, table: &str, block_idx: usize) -> PathBuf {
        self.cold_dir
            .join(sanitize_table(table))
            .join(format!("{block_idx}.blk"))
    }

    fn rel_handle(table: &str, block_idx: usize) -> Vec<u8> {
        format!("{}/{block_idx}.blk", sanitize_table(table)).into_bytes()
    }
}

impl BlockPersistence for LocalFileBlockPersistence {
    fn write_block(
        &self,
        table: &str,
        block_idx: usize,
        warm_block: &WarmBlock,
    ) -> Result<BlockHandle, String> {
        let path = self.block_path(table, block_idx);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("mkdir cold dir: {e}"))?;
        }
        let bytes = to_allocvec(warm_block).map_err(|e| format!("serialize: {e}"))?;
        // 原子写：先写 .tmp 再 rename，防崩溃读到半写文件。
        let tmp = path.with_extension("blk.tmp");
        let mut f = fs::File::create(&tmp).map_err(|e| format!("create tmp: {e}"))?;
        f.write_all(&bytes).map_err(|e| format!("write: {e}"))?;
        f.sync_all().map_err(|e| format!("fsync: {e}"))?;
        drop(f);
        fs::rename(&tmp, &path).map_err(|e| format!("rename: {e}"))?;
        // 🟠-17.16 修复：rename 后 fsync 父目录 metadata。
        // POSIX（ext4/xfs data=ordered）要求 rename 后父目录 metadata 落盘，否则
        // crash 后 rename 丢失 → 冷块消失。Windows 上 sync_all 对目录是 no-op 但无害。
        // pks_atomic_write_stream（io_util.rs:97-101）已有此步骤，本路径原先缺失。
        if let Some(parent) = path.parent() {
            if let Ok(dir) = fs::File::open(parent) {
                let _ = dir.sync_all();
            }
        }

        self.index
            .write()
            .insert((table.to_string(), block_idx), path);

        Ok(Self::rel_handle(table, block_idx))
    }

    fn read_block(
        &self,
        table: &str,
        block_idx: usize,
        handle: &BlockHandle,
    ) -> Result<Option<WarmBlock>, String> {
        // 优先用 index（O(1)），否则从 handle（相对路径）解析。
        let path = if let Some(p) = self.index.read().get(&(table.to_string(), block_idx)) {
            p.clone()
        } else {
            // handle = "{table}/{idx}.blk" 相对 cold_dir。
            // 安全：handle 路径必须属于当前 table（防 table_a 的 handle 读到 table_b 的块）。
            let rel = std::str::from_utf8(handle).map_err(|e| format!("handle utf8: {e}"))?;
            let want_prefix = format!("{}/", sanitize_table(table));
            let (parsed_table, parsed_idx) = match rel.rsplit_once('/') {
                Some((dir, file)) => (dir, file),
                None => ("", rel),
            };
            if parsed_table != sanitize_table(table)
                || parsed_idx != format!("{block_idx}.blk")
            {
                // handle 不匹配 (table, block_idx) → 视为块不存在（隔离）
                return Ok(None);
            }
            let _ = want_prefix; // 保留语义说明，sanitize 比对已在 parsed_table 完成
            self.cold_dir.join(rel)
        };

        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!("read {}: {e}", path.display())),
        };
        match from_bytes::<WarmBlock>(&bytes) {
            Ok(mut block) => {
                block.last_access = Some(std::time::Instant::now());
                Ok(Some(block))
            }
            Err(e) => Err(format!("deserialize: {e}")),
        }
    }

    fn delete_block(
        &self,
        table: &str,
        block_idx: usize,
        _handle: &BlockHandle,
    ) -> Result<(), String> {
        let path = self
            .index
            .write()
            .remove(&(table.to_string(), block_idx));
        if let Some(p) = path {
            // 删除失败不致命（块已被 promote 回 Warm，残留冷文件是垃圾可后续清理）
            let _ = fs::remove_file(&p);
        }
        Ok(())
    }

    fn list_blocks(&self, table: &str) -> Result<Vec<(usize, BlockHandle)>, String> {
        let sanitized = sanitize_table(table);
        let mut result = Vec::new();
        for ((t, idx), path) in self.index.read().iter() {
            if *t == table {
                // handle = 相对路径 bytes（与 write_block 返回一致）
                let rel = path.strip_prefix(&self.cold_dir).unwrap_or(path);
                result.push((*idx, rel.to_string_lossy().into_owned().into_bytes()));
            }
        }
        Ok(result)
    }
}

// 用于在 builder 里按 `Arc<dyn BlockPersistence>` 注入。
// 注：`cold_dir` 由 Arc<Self> 共享；多表并发 evict 走各自文件，无写竞争。
impl LocalFileBlockPersistence {
    /// 便捷构造：返回 Arc<dyn BlockPersistence>，供 builder 直接注入。
    pub fn into_arc(self) -> Arc<dyn BlockPersistence + Send + Sync> {
        Arc::new(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn sample_block(idx: usize) -> WarmBlock {
        WarmBlock {
            block_idx: idx,
            compressed_columns: vec![],
            raw_columns: vec![],
            keys: vec![10 * idx as i64, 10 * idx as i64 + 1],
            deleted: vec![false, true],
            row_count: 2,
            original_size: 512,
            compressed_size: 128,
            last_access: Some(std::time::Instant::now()),
        }
    }

    #[test]
    fn local_file_roundtrip() {
        let tmp = TempDir::new().unwrap();
        let p = LocalFileBlockPersistence::new(tmp.path()).unwrap();

        let block = sample_block(5);
        let handle = p.write_block("orders", 5, &block).unwrap();
        let loaded = p.read_block("orders", 5, &handle).unwrap().unwrap();
        assert_eq!(loaded.block_idx, 5);
        assert_eq!(loaded.keys, vec![50, 51]);

        // 删除后读不到
        let empty: Vec<u8> = Vec::new();
        p.delete_block("orders", 5, &empty).unwrap();
        let after = p.read_block("orders", 5, &handle).unwrap();
        assert!(after.is_none());
    }

    #[test]
    fn table_isolation() {
        // table A 的块不被 table B 读到（验证 table 维度）
        let tmp = TempDir::new().unwrap();
        let p = LocalFileBlockPersistence::new(tmp.path()).unwrap();

        let block = sample_block(3);
        let handle_a = p.write_block("table_a", 3, &block).unwrap();
        // 用 table_b 的 handle（同名相对路径）读 table_a 的块 → 读不到
        let handle_b = LocalFileBlockPersistence::rel_handle("table_b", 3);
        let wrong = p.read_block("table_b", 3, &handle_b).unwrap();
        assert!(wrong.is_none(), "table_b 不应读到 table_a 的块");

        let right = p.read_block("table_a", 3, &handle_a).unwrap().unwrap();
        assert_eq!(right.block_idx, 3);
    }

    #[test]
    fn read_missing_returns_none() {
        let tmp = TempDir::new().unwrap();
        let p = LocalFileBlockPersistence::new(tmp.path()).unwrap();
        let empty: Vec<u8> = Vec::new();
        let r = p.read_block("nope", 999, &empty).unwrap();
        assert!(r.is_none());
    }
}
