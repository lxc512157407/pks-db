/// 双缓冲 PaxBlock — 读写零竞争
///
/// 创意来源：显卡双缓冲（Double Buffering）
///   - 前台显示一帧，后台渲染下一帧，永远不卡
///   - PaxTable 的 Active Buffer 接受写入，Stable Buffer 服务读取
///   - Checkpoint 时原子 swap，读操作永远不阻塞
///
/// 附加特性：列级脏标记
///   - 传统：一张表 100 列，改 1 列 price，checkpoint 整张表
///   - 我们：只刷 dirty[col_idx] = true 的列，99% IO 减少
use std::sync::atomic::{AtomicU64, Ordering};

/// 列级脏标记位图
///
/// 每个 bit 对应 PaxBlock 中的一列。
/// insert/update 操作标记对应列为 dirty。
/// checkpoint 只序列化 dirty 的列。
///
/// 性能：Vec<AtomicU64>，无锁操作，支持任意列数。
#[derive(Debug)]
pub struct DirtyBitmap {
    /// bits[word] 的 bit[i] = 1 表示第 word*64+i 列有未刷盘的修改
    bits: Vec<AtomicU64>,
    /// 列数
    num_columns: usize,
    /// 自上次 checkpoint 以来的写入计数
    write_count: AtomicU64,
}

impl DirtyBitmap {
    /// 创建支持 num_columns 列的脏标记位图
    pub fn new(num_columns: usize) -> Self {
        let num_words = num_columns.div_ceil(64);
        let bits = (0..num_words).map(|_| AtomicU64::new(0)).collect();
        DirtyBitmap {
            bits,
            num_columns,
            write_count: AtomicU64::new(0),
        }
    }

    /// 标记指定列为脏
    #[inline]
    pub fn mark_dirty(&self, col_idx: usize) {
        if col_idx < self.num_columns {
            let word = col_idx / 64;
            let bit = col_idx % 64;
            self.bits[word].fetch_or(1u64 << bit, Ordering::Relaxed);
        }
        self.write_count.fetch_add(1, Ordering::Relaxed);
    }

    /// 标记所有列为脏（用于 insert 新行或整体 checkpoint）
    #[inline]
    pub fn mark_all_dirty(&self) {
        for word in &self.bits {
            word.fetch_or(!0u64, Ordering::Relaxed);
        }
        self.write_count.fetch_add(1, Ordering::Relaxed);
    }

    /// 检查某列是否脏
    #[inline]
    pub fn is_dirty(&self, col_idx: usize) -> bool {
        if col_idx >= self.num_columns {
            return false;
        }
        let word = col_idx / 64;
        let bit = col_idx % 64;
        (self.bits[word].load(Ordering::Relaxed) >> bit) & 1 == 1
    }

    /// 获取所有脏列索引
    pub fn dirty_columns(&self) -> Vec<usize> {
        let mut result = Vec::new();
        for (word_idx, word) in self.bits.iter().enumerate() {
            let bits = word.load(Ordering::Relaxed);
            if bits == 0 {
                continue;
            }
            for bit in 0..64u32 {
                let col = word_idx * 64 + bit as usize;
                if col >= self.num_columns {
                    break;
                }
                if (bits >> bit) & 1 == 1 {
                    result.push(col);
                }
            }
        }
        result
    }

    /// 是否有任何脏列
    #[inline]
    pub fn has_dirty(&self) -> bool {
        self.bits.iter().any(|w| w.load(Ordering::Relaxed) != 0)
    }

    /// 获取自上次 checkpoint 以来的写入计数
    pub fn write_count(&self) -> u64 {
        self.write_count.load(Ordering::Relaxed)
    }

    /// checkpoint 完成后重置
    pub fn reset(&self) {
        for word in &self.bits {
            word.store(0, Ordering::Relaxed);
        }
        self.write_count.store(0, Ordering::Relaxed);
    }
}

/// 双缓冲状态
///
/// PaxTable 内部维护 Active（写）和 Stable（读）两个视图。
/// 通过 ArcSwap 实现原子 swap，读操作永远无锁。
///
/// 生命周期：
///   1. 正常状态：Active 接受写入，Stable 服务读取（两者可能指向同一份数据）
///   2. Checkpoint 触发：
///      a. clone 当前 Active 作为新 Stable
///      b. Active 继续接受新写入（不受影响）
///      c. 后台线程将新 Stable save 到磁盘
///      d. save 完成后释放旧 Stable
///   3. 读操作：始终读 Stable，不受 checkpoint 影响
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BufferState {
    /// 正常模式：Active == Stable，无 checkpoint 进行中
    Normal,
    /// Checkpoint 进行中：Active 继续写入，Stable 正在刷盘
    Checkpointing,
}

/// Checkpoint 策略配置
pub struct CheckpointPolicy {
    /// 触发 checkpoint 的最小写入条数
    pub min_writes: u64,
    /// 触发 checkpoint 的最小时间间隔（ms）
    pub interval_ms: u64,
    /// 是否启用列级增量 checkpoint（只刷脏列）
    pub columnar_checkpoint: bool,
}

impl Default for CheckpointPolicy {
    fn default() -> Self {
        CheckpointPolicy {
            min_writes: 1000,
            interval_ms: 5000,
            columnar_checkpoint: true,
        }
    }
}

impl CheckpointPolicy {
    /// 嵌入式设备：低频 checkpoint，减少 IO
    pub fn embedded() -> Self {
        CheckpointPolicy {
            min_writes: 5000,
            interval_ms: 30000,
            columnar_checkpoint: true,
        }
    }

    /// 服务器：高频 checkpoint，减少恢复时间
    pub fn server() -> Self {
        CheckpointPolicy {
            min_writes: 500,
            interval_ms: 2000,
            columnar_checkpoint: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_dirty_bitmap_basic() {
        let bm = DirtyBitmap::new(10);
        assert!(!bm.has_dirty());

        bm.mark_dirty(3);
        assert!(bm.is_dirty(3));
        assert!(!bm.is_dirty(4));
        assert!(bm.has_dirty());

        let dirty = bm.dirty_columns();
        assert_eq!(dirty, vec![3]);

        bm.mark_dirty(7);
        let dirty = bm.dirty_columns();
        assert_eq!(dirty, vec![3, 7]);

        bm.reset();
        assert!(!bm.has_dirty());
        assert!(bm.dirty_columns().is_empty());
    }

    #[test]
    fn test_dirty_bitmap_all() {
        let bm = DirtyBitmap::new(5);
        bm.mark_all_dirty();
        assert!(bm.has_dirty());
        assert_eq!(bm.dirty_columns().len(), 5);
    }

    #[test]
    fn test_write_count() {
        let bm = DirtyBitmap::new(5);
        assert_eq!(bm.write_count(), 0);
        bm.mark_dirty(0);
        bm.mark_dirty(1);
        assert_eq!(bm.write_count(), 2);
        bm.mark_all_dirty();
        assert_eq!(bm.write_count(), 3);
        bm.reset();
        assert_eq!(bm.write_count(), 0);
    }

    /// B108: 验证超过 64 列时脏标记正确工作
    #[test]
    fn test_dirty_bitmap_over_64_columns() {
        let bm = DirtyBitmap::new(128);
        // 标记第 0、63、64、127 列
        bm.mark_dirty(0);
        bm.mark_dirty(63);
        bm.mark_dirty(64);
        bm.mark_dirty(127);

        assert!(bm.is_dirty(0));
        assert!(bm.is_dirty(63));
        assert!(bm.is_dirty(64));
        assert!(bm.is_dirty(127));
        assert!(!bm.is_dirty(1));
        assert!(!bm.is_dirty(65));

        let dirty = bm.dirty_columns();
        assert_eq!(dirty, vec![0, 63, 64, 127]);

        bm.reset();
        assert!(!bm.has_dirty());
    }

    /// B108: 验证 mark_all_dirty 对 >64 列正确工作
    #[test]
    fn test_dirty_bitmap_all_over_64() {
        let bm = DirtyBitmap::new(100);
        bm.mark_all_dirty();
        assert!(bm.has_dirty());
        let dirty = bm.dirty_columns();
        assert_eq!(dirty.len(), 100);
    }
}
