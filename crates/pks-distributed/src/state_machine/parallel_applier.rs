use super::*;
/// 乱序 Apply 待执行队列（PolarFS look-behind-buffer 思路简化版）
///
/// ## 设计
///
/// 标准 Raft 状态机按 index 顺序 Apply，限制了并发度。
/// ParallelRaft 允许乱序 Apply，但**有依赖关系的日志必须保持因果序**：
///
/// - **无依赖关系**（不同 table 的 Insert/Update/Delete）→ 可并行 Apply
/// - **有依赖关系**（同一 key 的 Update→Update、Delete→Insert）→ 仍需顺序
///
/// 本实现采用简化策略：
/// 1. 用 `BTreeMap<u64, RaftLogEntry>` 暂存未到 apply 时机的日志
/// 2. `next_to_apply` 维护"下一个可 Apply 的 index"
/// 3. 收到日志时：
///    - index == next_to_apply → 立即 Apply 并推进
///    - index > next_to_apply → 放入 pending（hole）
///    - index < next_to_apply → 跳过（重复）
/// 4. 推进 next_to_apply 时尝试 drain pending 中的可 Apply 日志
///
/// ## 与存储引擎的协调
///
/// 当前 PksDb 的 `StorageBackend` 写路径已经支持并发（内部有锁），
/// 简单把 Apply 拆成多线程调用是安全的。完整版需引入依赖图分析。
pub struct ParallelApplier {
    /// 底层状态机（按序 Apply）
    inner: Arc<dyn RaftStateMachine>,
    /// 下一个待 Apply 的 index
    next_to_apply: AtomicU64,
    /// pending 队列（hole 后到达的日志）
    pending: Mutex<std::collections::BTreeMap<u64, crate::types::RaftLogEntry>>,
    /// 乱序 Apply 统计
    stats: ParallelStats,
}

/// 乱序 Apply 统计
#[derive(Debug, Default)]
pub(crate) struct ParallelStats {
    /// 立即 Apply 次数（无 hole）
    immediate: AtomicU64,
    /// 缓冲到 pending 的次数（hole）
    buffered: AtomicU64,
    /// 从 pending drain 的次数
    drained: AtomicU64,
}

impl ParallelApplier {
    pub fn new(inner: Arc<dyn RaftStateMachine>) -> Self {
        let next = inner.last_applied().index + 1;
        Self {
            inner,
            next_to_apply: AtomicU64::new(next),
            pending: Mutex::new(std::collections::BTreeMap::new()),
            stats: ParallelStats::default(),
        }
    }

    /// 提交一条日志到 Apply 队列
    ///
    /// - 立即可 Apply（index == next）→ 同步 Apply
    /// - 需等待前置 → 放入 pending
    /// - 重复 → 跳过
    pub fn submit(&self, entry: &crate::types::RaftLogEntry) -> PksResult<()> {
        let next = self.next_to_apply.load(Ordering::Acquire);

        if entry.index < next {
            // 已 Apply 过（重复或乱序到达的旧日志）
            tracing::trace!(
                index = entry.index,
                next,
                "ParallelApplier: 跳过已 Apply 日志"
            );
            return Ok(());
        }

        if entry.index == next {
            // 立即 Apply
            self.stats.immediate.fetch_add(1, Ordering::Relaxed);
            self.apply_one(entry)?;
            self.drain_pending()?;
        } else {
            // Hole：index > next，缓冲到 pending
            self.stats.buffered.fetch_add(1, Ordering::Relaxed);
            tracing::debug!(
                index = entry.index,
                next,
                "hole detected; buffering entry to pending"
            );
            let mut pending = self.pending.lock();
            pending.insert(entry.index, entry.clone());
        }

        Ok(())
    }

    /// Apply 单条日志（带幂等保护）
    pub(crate) fn apply_one(&self, entry: &crate::types::RaftLogEntry) -> PksResult<()> {
        self.inner.apply(entry)?;
        self.next_to_apply.store(entry.index + 1, Ordering::Release);
        Ok(())
    }

    /// 从 pending 中连续 drain 出可 Apply 的日志
    pub(crate) fn drain_pending(&self) -> PksResult<()> {
        loop {
            let next = self.next_to_apply.load(Ordering::Acquire);
            let mut pending = self.pending.lock();

            match pending.remove(&next) {
                Some(entry) => {
                    drop(pending);
                    self.stats.drained.fetch_add(1, Ordering::Relaxed);
                    self.apply_one(&entry)?;
                }
                None => return Ok(()),
            }
        }
    }

    /// 当前已 Apply 的最大 index（内部方法）
    pub fn applied_position(&self) -> AppliedPosition {
        let next = self.next_to_apply.load(Ordering::Acquire);
        AppliedPosition {
            term: 0, // 简化：不追踪 term
            index: next.saturating_sub(1),
        }
    }

    /// pending 队列大小（用于监控）
    pub fn pending_len(&self) -> usize {
        self.pending.lock().len()
    }

    /// 统计信息快照
    pub fn stats(&self) -> (u64, u64, u64) {
        (
            self.stats.immediate.load(Ordering::Relaxed),
            self.stats.buffered.load(Ordering::Relaxed),
            self.stats.drained.load(Ordering::Relaxed),
        )
    }
}

impl RaftStateMachine for ParallelApplier {
    fn apply(&self, entry: &crate::types::RaftLogEntry) -> PksResult<()> {
        // 委托给 submit（带 hole 处理 + drain）
        self.submit(entry)
    }

    fn create_snapshot(&self) -> PksResult<Snapshot> {
        self.inner.create_snapshot()
    }

    fn restore_snapshot(&self, snapshot: &Snapshot) -> PksResult<()> {
        self.inner.restore_snapshot(snapshot)?;
        // 恢复后重置 next_to_apply
        let pos = snapshot.last_included_index;
        self.next_to_apply.store(pos + 1, Ordering::Release);
        self.pending.lock().clear();
        Ok(())
    }

    fn last_applied(&self) -> AppliedPosition {
        self.applied_position()
    }

    fn recover_from_wal(&self, entries: &[WalEntry]) -> usize {
        // 顺序恢复（避免乱序恢复的复杂性）
        self.inner.recover_from_wal(entries)
    }
}

