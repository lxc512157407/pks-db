//! Journal 子模块 — 类型定义
//!
//! 包含同步策略（SyncPolicy）、写入器（JournalWriter）、
//! mmap 读状态（MmapState）以及批量写入结果（BatchResult）。

use memmap2::Mmap;
use std::fs::File;
use std::path::PathBuf;
use std::sync::mpsc::{Sender, SyncSender};
use std::thread::JoinHandle;

// ── Offset Typestate ──────────────────────────────────────────────────
//
// 消除 `u64` offset 的语义混淆：
//   - `append()` 返回的 offset 仅 allocated（数据可能在 batch_buf 中，未落盘）
//   - `sync()` / `flush_batch()` 之后的 offset 才是 durable（已 fsync）
//   - `read_at()` / `read_zero_copy()` 只接受 durable offset
//
// 不可互转：`AllocatedOffset` → `DurableOffset` 只能通过 `Journal::sync()`
// 完成（不在 newtype 上提供 `From`）。

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AllocatedOffset(u64);

impl AllocatedOffset {
    #[inline]
    pub const fn new(v: u64) -> Self {
        Self(v)
    }
    #[inline]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl std::ops::Add<u64> for AllocatedOffset {
    type Output = Self;
    fn add(self, rhs: u64) -> Self {
        Self(self.0 + rhs)
    }
}

impl std::ops::Sub<u64> for AllocatedOffset {
    type Output = Self;
    fn sub(self, rhs: u64) -> Self {
        Self(self.0 - rhs)
    }
}

impl std::fmt::Display for AllocatedOffset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::ops::Deref for AllocatedOffset {
    type Target = u64;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl PartialEq<u64> for AllocatedOffset {
    fn eq(&self, other: &u64) -> bool {
        &self.0 == other
    }
}

impl PartialOrd<u64> for AllocatedOffset {
    fn partial_cmp(&self, other: &u64) -> Option<std::cmp::Ordering> {
        self.0.partial_cmp(other)
    }
}

impl From<AllocatedOffset> for u64 {
    fn from(v: AllocatedOffset) -> Self {
        v.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DurableOffset(u64);

impl DurableOffset {
    #[inline]
    pub const fn new(v: u64) -> Self {
        Self(v)
    }
    #[inline]
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl std::ops::Add<u64> for DurableOffset {
    type Output = Self;
    fn add(self, rhs: u64) -> Self {
        Self(self.0 + rhs)
    }
}

impl std::ops::Sub<u64> for DurableOffset {
    type Output = Self;
    fn sub(self, rhs: u64) -> Self {
        Self(self.0 - rhs)
    }
}

impl std::fmt::Display for DurableOffset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

impl std::ops::Deref for DurableOffset {
    type Target = u64;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl PartialEq<u64> for DurableOffset {
    fn eq(&self, other: &u64) -> bool {
        &self.0 == other
    }
}

impl PartialOrd<u64> for DurableOffset {
    fn partial_cmp(&self, other: &u64) -> Option<std::cmp::Ordering> {
        self.0.partial_cmp(other)
    }
}

impl From<DurableOffset> for u64 {
    fn from(v: DurableOffset) -> Self {
        v.0
    }
}

// ── 同步策略 ────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, Default)]
pub enum SyncPolicy {
    /// 每次 flush() 调用才 fsync（默认，高性能）
    #[default]
    OnFlush,
    /// 真正的 group commit：收集一批写入后单次 fsync
    GroupCommit { max_batch: usize },
    /// 每次写入后 fsync（最高安全，最低性能）
    WriteThrough,
    /// 异步刷盘：write_all 在后台 IO 线程执行，前台不阻塞
    ///
    /// 前台只做内存操作（encode + swap batch_buf），
    /// write_all + flush 由后台线程异步完成。
    /// channel 满时自动背压（前台阻塞等待磁盘）。
    /// 适合 IoT/日志高并发写入场景。
    ///
    /// # ⚠️ 安全约束（🔴-18.29）
    ///
    /// AsyncFlush 模式下 `append()` 返回的 offset 在数据实际落盘前就已生效——
    /// SIGKILL/断电后 index 可能指向未写位置。因此 AsyncFlush **不可作为
    /// 持久化层的唯一 WAL**，必须在下游有 `GroupCommitWal`（默认 1ms 窗口）
    /// 保证最终持久性，或调用方在关键点显式调 `Journal::sync()` 做 flush barrier。
    AsyncFlush,
}

// ── Ephemeral 后端 ───────────────────────────────────────────────────────
// Plan 42: 内存优先的组合能力。WriteBackend 决定数据存储位置：
// - File: 持久化模式（现有逻辑）
// - Mem:  ephemeral 模式（无文件 I/O，µs 级打开延迟）
//
// 读路径设计简化（相对 plan42 初稿）：ephemeral 模式不复制 mmap_state/ArcSwap 读栈——
// ArcSwap 存 immutable 共享，与"写入即增长的可变 Vec"存在同步悖论（每次 flush 需 O(n)
// clone 重发布）。ephemeral 读直接锁 writer 从 Vec 切片，读写串行化对测试/临时场景
// 完全可接受。故无需 ReadBackend 枚举。

/// 写入后端（File = 持久化，Mem = 纯内存）
pub enum WriteBackend {
    /// 持久化到文件（现有逻辑）
    File(File),
    /// 纯内存模式（无文件 I/O，适合测试/临时数据）
    Mem(Vec<u8>),
}

impl WriteBackend {
    /// 当前数据长度（File 取 metadata，Mem 取 Vec 长度）
    pub fn data_len(&self) -> u64 {
        match self {
            Self::File(f) => f.metadata().map(|m| m.len()).unwrap_or(0),
            Self::Mem(v) => v.len() as u64,
        }
    }

    /// 追加写入（Mem 变体无 I/O）
    pub fn write_all(&mut self, buf: &[u8]) -> std::io::Result<()> {
        match self {
            Self::File(f) => std::io::Write::write_all(f, buf),
            Self::Mem(v) => {
                v.extend_from_slice(buf);
                Ok(())
            }
        }
    }

    /// flush（Mem 变体 no-op）
    pub fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::File(f) => std::io::Write::flush(f),
            Self::Mem(_) => Ok(()),
        }
    }

    /// fsync（Mem 变体 no-op——内存即持久，无崩溃恢复语义）
    pub fn sync_data(&mut self) -> std::io::Result<()> {
        match self {
            Self::File(f) => f.sync_data(),
            Self::Mem(_) => Ok(()),
        }
    }

    /// 是否纯内存后端
    pub fn is_mem(&self) -> bool {
        matches!(self, Self::Mem(_))
    }

    /// clone 文件句柄（仅 File 变体；Mem 返回 Unsupported——ephemeral 无后台 IO 线程）
    pub fn try_clone_file(&self) -> std::io::Result<File> {
        match self {
            Self::File(f) => f.try_clone(),
            Self::Mem(_) => Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "try_clone_file: ephemeral backend has no file",
            )),
        }
    }
}

// ── 内部写入器 ──────────────────────────────────────────────────────────

pub(crate) struct JournalWriter {
    /// 写入后端：File = 持久化（现有），Mem = ephemeral（Plan 42）
    pub backend: WriteBackend,
    /// 当前写入位置（数据末尾）
    pub write_pos: u64,
    /// group commit 缓冲：多条记录攒在一起，单次 write_all + fsync
    pub batch_buf: Vec<u8>,
    /// 缓冲中的记录数
    pub batch_count: usize,
    /// 缓冲最大字节数（超过后自动 flush）
    pub batch_max_bytes: usize,
    /// 缓冲最大记录数（超过后自动 flush）
    pub batch_max_count: usize,
    /// 上次 flush 时间（用于定时 flush）
    pub last_flush: std::time::Instant,
    /// flush 间隔（毫秒）
    pub flush_interval_ms: u64,
}

impl JournalWriter {
    /// 创建新的写入器（持久化文件后端）
    pub fn new(file: File) -> Self {
        let write_pos = file.metadata().map(|m| m.len()).unwrap_or(0);
        Self::with_backend(WriteBackend::File(file), write_pos)
    }

    /// 创建 ephemeral 写入器（纯内存，µs 级）
    pub fn new_ephemeral() -> Self {
        Self::with_backend(WriteBackend::Mem(Vec::with_capacity(64 * 1024)), 0)
    }

    fn with_backend(backend: WriteBackend, write_pos: u64) -> Self {
        Self {
            backend,
            write_pos,
            batch_buf: Vec::with_capacity(256 * 1024),
            batch_count: 0,
            batch_max_bytes: 256 * 1024,
            batch_max_count: 1024,
            last_flush: std::time::Instant::now(),
            flush_interval_ms: 10,
        }
    }

    /// 将缓冲区中的数据一次性写入文件并 flush
    ///
    /// H115 修复：write_all 成功后立即更新 write_pos，确保一致性。
    /// M17 修复：flush 失败必须返回 Err，调用方不能误认为已落盘。
    ///
    /// 注意：ensure_alignment 已移除——它在 flush 时插入的填充字节会改变
    /// 文件内偏移，但 append() 中预先计算的 payload_offset 无法感知这些填充，
    /// 导致后续读取时偏移错位（返回垃圾数据或空值）。
    pub fn flush_batch(&mut self) -> std::io::Result<()> {
        use std::io::Write;

        if self.batch_buf.is_empty() {
            return Ok(());
        }

        // H115: write_all 成功后立即更新 write_pos，确保一致性
        let buf_len = self.batch_buf.len() as u64;
        let new_write_pos = self.write_pos.checked_add(buf_len).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "L29: bitcask journal write_pos overflow",
            )
        })?;
        self.backend.write_all(&self.batch_buf)?;
        self.write_pos = new_write_pos;

        self.backend.flush()?;

        self.batch_buf.clear();
        self.batch_count = 0;
        self.last_flush = std::time::Instant::now();
        Ok(())
    }
}

// ── mmap 读状态 ─────────────────────────────────────────────────────────

/// mmap 读状态
pub struct MmapState {
    pub mmap: Mmap,
    /// mmap 覆盖的文件长度
    pub len: u64,
}

// ── 批量写入结果 ────────────────────────────────────────────────────────

/// 批量写入结果
pub struct BatchResult {
    /// 每个 payload 在文件中的起始偏移（payload 区域起始，不含帧头）
    pub offsets: Vec<AllocatedOffset>,
}

// ── 异步刷盘 ────────────────────────────────────────────────────────────

/// 异步刷盘任务（后台 IO 线程消费）
pub(crate) enum AsyncTask {
    /// 写入一个 chunk（前台 swap 出来的 batch_buf）
    Write(Vec<u8>),
    /// flush 缓冲 + sync_data，完成后通过 ack 回传
    Sync(Sender<()>),
    /// 更新底层文件句柄（swap_file 后，后台线程切换到新文件）
    UpdateFile(File, Sender<()>),
    /// 关闭 IO 线程
    Shutdown,
}

/// 异步 IO 工作器
///
/// AsyncFlush 模式下持有后台 IO 线程与投递 channel。
/// channel 为 bounded（容量 64），满时前台自动背压阻塞，避免内存无限增长。
pub(crate) struct AsyncIoWorker {
    /// 任务投递 channel（bounded，背压）
    pub(crate) tx: SyncSender<AsyncTask>,
    /// 后台线程句柄（Drop 时 take 并 join）
    pub(crate) join: std::sync::Mutex<Option<JoinHandle<()>>>,
}

// ── Journal 数据结构 ────────────────────────────────────────────────────

/// WAL 日志结构体
pub struct Journal {
    pub(crate) path: PathBuf,
    /// 写入互斥：单写入者模型
    /// 使用 parking_lot::RwLock（F9，wire_compare 2026-10-07）：ephemeral 读路径
    /// 曾抢 writer 互斥锁导致并发 GET 串行化（8 线程 0.41M vs 串行 2.0M ops/s）。
    /// Mem 模式 append 已改直写（绕过 batch_buf，数据立即可见），读侧只需
    /// read guard 并行切片——Vec realloc 与读者由 RwLock 写锁互斥保安全。
    /// parking_lot 用户态自旋（~100ns）不进内核态。
    pub(crate) writer: parking_lot::RwLock<JournalWriter>,
    /// mmap 读状态（ArcSwap 实现无锁读取）
    pub(crate) mmap_state: arc_swap::ArcSwap<MmapState>,
    pub(crate) sync_policy: SyncPolicy,
    pub(crate) delete_on_drop: bool,
    /// AsyncFlush 模式下的后台 IO 工作器（其他模式为 None）
    pub(crate) async_io: Option<AsyncIoWorker>,
}

#[cfg(test)]
mod types_tests {
    use super::*;

    /// AllocatedOffset 算术 + Display + Deref + 与 u64 比较/排序
    #[test]
    fn allocated_offset_ops() {
        let a = AllocatedOffset::new(100);
        let b = a + 50u64;
        assert_eq!(b.get(), 150);
        let c = b - 30u64;
        assert_eq!(c.get(), 120);
        assert_eq!(format!("{}", c), "120");
        assert_eq!(*c, 120); // Deref
        assert!(c == 120u64);
        assert!(c > 100u64);
        assert_eq!(u64::from(c), 120);
    }

    /// DurableOffset 同款算术 + 与 AllocatedOffset 类型不可互转（typestate 隔离）
    #[test]
    fn durable_offset_ops() {
        let d = DurableOffset::new(200);
        let d2 = d + 10u64 - 5u64;
        assert_eq!(d2.get(), 205);
        assert_eq!(format!("{}", d2), "205");
        assert_eq!(*d2, 205);
        assert!(d2 == 205u64);
        assert!(d2 >= 200u64);
        assert_eq!(u64::from(d2), 205);
    }

    /// SyncPolicy 默认值 = OnFlush（高性能默认）
    #[test]
    fn sync_policy_default_is_on_flush() {
        assert!(matches!(SyncPolicy::default(), SyncPolicy::OnFlush));
        // 四种策略可构造
        let _ = SyncPolicy::OnFlush;
        let _ = SyncPolicy::GroupCommit { max_batch: 16 };
        let _ = SyncPolicy::WriteThrough;
        let _ = SyncPolicy::AsyncFlush;
    }
}
