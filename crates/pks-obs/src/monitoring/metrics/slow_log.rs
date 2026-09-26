use super::*;
/// 单条慢查询记录（plan31 2.2：慢查询页数据源）。
///
/// 与 `QueryTracker`（表×操作聚合统计）不同，本结构保存**逐条**慢查询事件，
/// 供 dashboard 按 trace_id/table/latency 排查。时间戳是 Unix 毫秒（前端
/// 直接格式化）；不带请求体（可能含敏感过滤值），只有定位所需的最小字段。
#[derive(Debug, Clone, serde::Serialize)]
pub struct SlowQueryRecord {
    /// 完成时刻（Unix epoch 毫秒）
    pub finished_at_ms: u64,
    /// 耗时（微秒）
    pub latency_us: u64,
    /// 操作类型（DSQP 操作名，如 "select"）
    pub query_type: String,
    /// 目标表（部分操作无表，为空串）
    pub table: String,
    /// 是否成功
    pub success: bool,
    /// 请求级追踪 ID（可缺失）
    pub trace_id: Option<String>,
}

/// 慢查询环形日志（有界，默认保留最近 200 条）。
///
/// 满了覆盖最旧记录（VecDeque 环语义），不阻塞查询路径——单 Mutex 短临界区
/// 仅做 push + pop，微秒级；判定/入队都发生在 `record_query_detailed` 内，
/// 该函数本身已在查询完成后的非热路径上。
#[derive(Debug)]
pub struct SlowQueryLog {
    records: Mutex<VecDeque<SlowQueryRecord>>,
    max_records: usize,
    /// 累计被阈值判定为慢查询的总数（含已被环形覆盖的，用于"丢弃了多少"的口径）
    total_slow: AtomicU64,
}

impl SlowQueryLog {
    pub fn new(max_records: usize) -> Self {
        SlowQueryLog {
            records: Mutex::new(VecDeque::with_capacity(max_records.min(1024))),
            max_records: max_records.max(1),
            total_slow: AtomicU64::new(0),
        }
    }

    /// 追加一条慢查询记录（环形覆盖最旧）。
    pub fn push(&self, record: SlowQueryRecord) {
        self.total_slow.fetch_add(1, Ordering::Relaxed);
        if let Ok(mut q) = self.records.lock() {
            if q.len() >= self.max_records {
                q.pop_front();
            }
            q.push_back(record);
        }
    }

    /// 快照（最新在前）。锁中毒时返回空——观测数据不值得让查询路径 panic。
    pub fn snapshot(&self) -> Vec<SlowQueryRecord> {
        self.records
            .lock()
            .map(|q| q.iter().rev().cloned().collect())
            .unwrap_or_default()
    }

    /// 累计慢查询总数（含已被环形覆盖的）。
    pub fn total_slow(&self) -> u64 {
        self.total_slow.load(Ordering::Relaxed)
    }

    /// 当前保留条数。
    pub fn len(&self) -> usize {
        self.records.lock().map(|q| q.len()).unwrap_or(0)
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn clear(&self) {
        if let Ok(mut q) = self.records.lock() {
            q.clear();
        }
    }
}

