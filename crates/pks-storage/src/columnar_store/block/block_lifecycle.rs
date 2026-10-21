use super::*;
impl ColumnBlock {
/// 解码列帧的实际字节权重（十四期刀②帧缓存 weigher 用）——
/// typed 主 buffer 宽度 × 行数 + null 位图。估算口径，非精确。
    pub fn estimated_bytes(&self) -> usize {
        use crate::columnar_store::types::TypedColumn as TC;
        let per_row = match &self.data {
            TC::I64(_) | TC::F64(_) | TC::Time(_) | TC::Timestamp(_) => 8,
            TC::I32(_) | TC::Date(_) | TC::U32(_) | TC::F32(_) | TC::IPv4(_) => 4,
            TC::I16(_) | TC::U16(_) => 2,
            TC::I8(_) | TC::U8(_) | TC::Bool(_) | TC::I4(_) => 1,
            TC::Uuid(_) | TC::IPv6(_) => 16,
            TC::MacAddr(_) => 8,
            _ => 16, // Str/Bytes/Json/Decimal128/Uuid：上界近似
        };
        per_row * self.row_count + self.null_bitmap.len()
    }

    pub fn new() -> Self {
        ColumnBlock {
            data: TypedColumn::I64(std::sync::Arc::new(Vec::new())),
            pending: Vec::with_capacity(BLOCK_SIZE),
            null_bitmap: Vec::with_capacity(BLOCK_SIZE),
            zone_map: None,
            gin: None,
            encoding: Encoding::Plain,
            row_count: 0,
        }
    }

    /// 零分配空列占位——pax 投影懒解压的"非投影列"槽位（读侧跳列路径）。
    /// 与 `new()` 的区别：不预留 BLOCK_SIZE 容量。
    ///
    /// BATCH-15 六期：thread_local 复用单个共享空块（Arc clone 计数 +/-
    /// 替代每次 Arc::new 堆分配）——lineitem 投影扫描每块 ~14 非投影列，
    /// 1172 块 = 1.6 万次 Arc::new churn，全指向等价的不可变空值。
    /// 共享块不可变（空 Vec 永不写入），仅 Arc 强计数变化，无线程安全问题。
    pub fn empty() -> Self {
        thread_local! {
            static EMPTY_I64: std::sync::Arc<Vec<i64>> = std::sync::Arc::new(Vec::new());
        }
        ColumnBlock {
            data: TypedColumn::I64(EMPTY_I64.with(|e| std::sync::Arc::clone(e))),
            pending: Vec::new(),
            null_bitmap: Vec::new(),
            zone_map: None,
            gin: None,
            encoding: Encoding::Plain,
            row_count: 0,
        }
    }

    /// 从值列表直接构造（跳过双阶段，一步归一化）
    pub fn from_values(values: Vec<ColumnValue>) -> Self {
        Self::from_slice(&values)
    }

    /// 从切片直接构造（零 clone，直接走二进制边界 TypedColumn::from_values）
    pub fn from_slice(values: &[ColumnValue]) -> Self {
        let n = values.len();
        let (data, null_bitmap) = TypedColumn::from_values(values);
        ColumnBlock {
            data,
            pending: Vec::new(),
            null_bitmap,
            zone_map: None,
            gin: None,
            encoding: Encoding::Plain,
            row_count: n,
        }
    }

    /// 追加一行（Building 阶段）
    pub fn push(&mut self, value: ColumnValue) {
        let is_null = value.is_null();
        self.pending.push(value);
        self.null_bitmap.push(is_null);
        self.row_count += 1;
    }

    /// 归一化：将 pending 缓冲转换为 TypedColumn（Building → Finalized）
    ///
    /// 幂等：多次调用安全（pending 为空时跳过）。
    pub fn finalize(&mut self) {
        if self.pending.is_empty() {
            return;
        }
        let (typed, nulls) = TypedColumn::from_values(&self.pending);
        self.data = typed;
        // null_bitmap 在 push 时已维护，优先使用；fallback 到 from_values 结果
        if self.null_bitmap.is_empty() {
            self.null_bitmap = nulls;
        }
        self.pending.clear();
        self.pending.shrink_to_fit();
    }

    /// 是否已满
    pub fn is_full(&self) -> bool {
        self.row_count >= BLOCK_SIZE
    }

    /// 是否已完成归一化（pending 为空且 data 非空）
    pub fn is_finalized(&self) -> bool {
        self.pending.is_empty() && self.row_count > 0
    }
}
