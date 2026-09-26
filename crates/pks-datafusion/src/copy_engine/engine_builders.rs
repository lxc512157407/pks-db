use super::*;
impl<'a> CopyEngine<'a> {
    /// 创建复制引擎（默认批次大小 10_000）。
    pub fn new(db: &'a PksDb, session: &'a PksSessionContext) -> Self {
        Self {
            db,
            session,
            batch_size: 10_000,
            parallelism: 4,
            buffer_mb: 64,
            memory_limit_mb: 1024,
            enable_compression: true,
            enable_vectorized_write: true,
            enable_encryption: false,
            enable_checksum: false,
        }
    }

    /// 覆盖默认批次大小（单批写入行数）。
    ///
    /// 较小的值降低内存峰值但增加写入轮次；较大的值提升吞吐但占用更多内存。
    /// 链式调用：`CopyEngine::new(db, ctx).with_batch_size(5000)`。
    pub fn with_batch_size(mut self, batch_size: usize) -> Self {
        if batch_size > 0 {
            self.batch_size = batch_size;
        }
        self
    }

    /// §十 并行度（Arrow→rows 解码并行线程数，1=串行）。
    pub fn with_parallelism(mut self, parallelism: usize) -> Self {
        if parallelism > 0 {
            self.parallelism = parallelism;
        }
        self
    }

    /// §十 缓冲区大小（MB）。
    pub fn with_buffer_mb(mut self, buffer_mb: usize) -> Self {
        if buffer_mb > 0 {
            self.buffer_mb = buffer_mb;
        }
        self
    }

    /// §十 内存限制（MB）。
    pub fn with_memory_limit_mb(mut self, memory_limit_mb: usize) -> Self {
        if memory_limit_mb > 0 {
            self.memory_limit_mb = memory_limit_mb;
        }
        self
    }

    /// §十 启用/禁用压缩。
    pub fn with_compression(mut self, enable: bool) -> Self {
        self.enable_compression = enable;
        self
    }

    /// §十 启用/禁用向量化写入。
    pub fn with_vectorized_write(mut self, enable: bool) -> Self {
        self.enable_vectorized_write = enable;
        self
    }

    /// §十 启用/禁用数据加密。
    pub fn with_encryption(mut self, enable: bool) -> Self {
        self.enable_encryption = enable;
        self
    }

    /// §十 启用/禁用校验和。
    pub fn with_checksum(mut self, enable: bool) -> Self {
        self.enable_checksum = enable;
        self
    }
}
