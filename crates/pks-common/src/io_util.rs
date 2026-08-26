//! Repo 级持久化 IO 工具函数。
//!
//! 系统性观察 S-1: fsync 盲区是 repo 级系统性问题。
//! 本模块封装「写 → fsync → rename → fsync 父目录」标准范式,
//! 替代散落的 `std::fs::write + rename` 无 fsync 模式。

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

/// 写文件并 fsync 数据到磁盘。
///
/// 等效于 `std::fs::write` 但保证数据落盘（非仅 page cache）。
/// 用于 auto_id.dat、配置等单次写入场景。
pub fn pks_sync_write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut f = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .open(path)?;
    f.write_all(data)?;
    f.sync_all()?;
    Ok(())
}

/// 追加文件并 fsync 数据到磁盘。
///
/// 用于追加式 WAL 等场景（write + sync_all 循环）。
pub fn pks_sync_append(path: &Path, data: &[u8]) -> std::io::Result<()> {
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(data)?;
    f.sync_all()?;
    Ok(())
}

/// 原子写入: write tmp → fsync tmp → rename → fsync 父目录。
///
/// POSIX 不保证 rename 前文件数据已落盘;本函数显式执行四步:
/// 1. `create_dir_all(parent)` — 确保父目录存在（🟠-6 审计批次 03 新增）
/// 2. `write(tmp)` + `sync_all(tmp)` — 数据落盘
/// 3. `rename(tmp, dst)` — 原子替换
/// 4. `sync_all(parent_dir)` — 目录元数据落盘(保证 rename 持久)
///
/// tmp 文件名嵌入 PID 避免并发碰撞。
///
/// 🟠-6（审计批次 03）：新增 `create_dir_all(parent)`。原实现若父目录不存在，
/// `OpenOptions::open(&tmp_path)` 直接返回 NotFound 错误——调用方需手动确保父目录。
/// 此修复使 `ConfigHierarchy::save_binary`、`PksConfig::save` 等所有调用方
/// 自动创建父目录，消除"save 到不存在目录失败"的易用性缺陷。
/// `create_dir_all` 是幂等的（目录已存在时 no-op），对现有调用方零行为变更。
pub fn pks_atomic_write(path: &Path, data: &[u8]) -> std::io::Result<()> {
    // 🟠-6：确保父目录存在。幂等操作——目录已存在时无副作用。
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp_path = atomic_tmp_path(path);
    {
        let mut f = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .open(&tmp_path)?;
        f.write_all(data)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp_path, path)?;
    // fsync 父目录（Windows 上 File::sync_all 对目录是 no-op, Linux 上保证 rename 持久）
    if let Some(parent) = path.parent()
        && let Ok(dir) = File::open(parent)
        && let Err(e) = dir.sync_all()
    {
        tracing::warn!(parent = %parent.display(), error = ?e, "🟠-18.125 parent-directory fsync failed; rename durability not guaranteed on Linux");
    }
    Ok(())
}

/// 原子写入（流式版本）：write tmp → fsync tmp → rename → fsync 父目录。
///
/// 与 [`pks_atomic_write`] 相同的四步范式，但数据通过 `write_fn` 闭包流式写入
/// （适用于 PAX 分块写入等无法一次性拿到完整 `&[u8]` 的场景）。
/// 闭包接收 BufWriter，负责写入全部内容并 flush；fsync/rename 由本函数统一处理。
pub fn pks_atomic_write_stream<F>(path: &Path, write_fn: F) -> std::io::Result<()>
where
    F: FnOnce(&mut std::io::BufWriter<File>) -> std::io::Result<()>,
{
    // 🟠-6：确保父目录存在（与 pks_atomic_write 对齐，幂等）
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp_path = atomic_tmp_path(path);
    {
        let result = (|| -> std::io::Result<()> {
            let file = OpenOptions::new()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&tmp_path)?;
            let mut w = std::io::BufWriter::new(file);
            write_fn(&mut w)?;
            w.flush()?;
            // fsync 文件内容（rename 前必须确保数据落盘）
            w.get_ref().sync_all()?;
            Ok(())
        })();
        if let Err(e) = result {
            // 写入失败：目标路径保持原状（原子性保证），tmp 须清理——
            // 此前泄漏（PID+TID 命名文件残留磁盘），故障注入测试可复现。
            let _ = std::fs::remove_file(&tmp_path);
            return Err(e);
        }
    }
    // 原子 rename（同文件系统内目录项交换）
    std::fs::rename(&tmp_path, path)?;
    // fsync 父目录（Windows 上对目录是 no-op，Linux 上保证 rename 持久）
    if let Some(parent) = path.parent()
        && let Ok(dir) = File::open(parent)
        && let Err(e) = dir.sync_all()
    {
        tracing::warn!(parent = %parent.display(), error = ?e, "🟠-18.125 parent-directory fsync failed; rename durability not guaranteed on Linux");
    }
    Ok(())
}

/// 生成唯一 tmp 路径: 同目录 + 文件名嵌入 PID + ThreadId。
///
/// 嵌入 PID + ThreadId 避免同进程多线程并发写入同一 tmp 文件覆盖碰撞。
pub fn atomic_tmp_path(path: &Path) -> PathBuf {
    let pid = std::process::id();
    let tid_hash = format!("{:?}", std::thread::current().id())
        .bytes()
        .fold(0u64, |acc, b| acc.wrapping_mul(31).wrapping_add(b as u64))
        % 1_000_000;
    match path.file_name() {
        Some(name) => path.with_file_name(format!(
            "{}.tmp.{}.{}",
            name.to_string_lossy(),
            pid,
            tid_hash
        )),
        None => path.with_extension(format!("tmp.{}.{}", pid, tid_hash)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn sync_write_creates_file() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("test.txt");
        pks_sync_write(&path, b"hello").unwrap();
        let content = std::fs::read(&path).unwrap();
        assert_eq!(&content, b"hello");
    }

    #[test]
    fn sync_append_adds_data() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("test.log");
        pks_sync_append(&path, b"line1\n").unwrap();
        pks_sync_append(&path, b"line2\n").unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        assert_eq!(content, "line1\nline2\n");
    }

    #[test]
    fn atomic_write_replaces_existing() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("target.json");
        std::fs::write(&path, b"old").unwrap();
        pks_atomic_write(&path, b"new").unwrap();
        let content = std::fs::read(&path).unwrap();
        assert_eq!(&content, b"new");
    }

    #[test]
    fn atomic_write_creates_missing() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("new.json");
        pks_atomic_write(&path, b"data").unwrap();
        assert!(path.exists());
        let content = std::fs::read(&path).unwrap();
        assert_eq!(&content, b"data");
    }

    #[test]
    fn atomic_write_no_tmp_leftover() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("clean.json");
        pks_atomic_write(&path, b"data").unwrap();
        // tmp 文件不应残留
        let entries: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert_eq!(entries.len(), 1);
    }
}
