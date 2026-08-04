/// StorageCore trait — 裸读写接口（最底层存储抽象）
///
/// 设计原则：
/// - 最小化接口：只提供字节级 key-value 读写
/// - 无业务语义：不感知表、字段、事务等上层概念
/// - 可组合：通过 Pipeline 叠加 WAL/Crypto/Compression 等层
///
/// Pipeline 模式：
/// ```text
///   上层调用 → [PipeStage: WAL] → [PipeStage: Crypto] → [StorageCore: Bitcask]
/// ```
use crate::error::PksResult;

/// 裸读写接口 — 存储引擎的最底层抽象
pub trait StorageCore: Send + Sync {
    /// 获取 key 对应的原始字节
    fn get_raw(&self, key: &[u8]) -> PksResult<Option<Vec<u8>>>;

    /// 写入 key-value（原始字节）
    fn put_raw(&self, key: &[u8], value: &[u8]) -> PksResult<()>;

    /// 删除 key
    fn delete_raw(&self, key: &[u8]) -> PksResult<()>;

    /// 检查 key 是否存在
    fn exists_raw(&self, key: &[u8]) -> PksResult<bool> {
        Ok(self.get_raw(key)?.is_some())
    }

    /// 批量写入（默认逐条实现，引擎可覆盖优化）
    fn put_batch_raw(&self, entries: &[(&[u8], &[u8])]) -> PksResult<()> {
        for (key, value) in entries {
            self.put_raw(key, value)?;
        }
        Ok(())
    }

    /// 扫描所有 key-value（默认返回 NotImplemented 错误，引擎必须覆盖）
    ///
    /// **警告**：未覆盖此方法的引擎会导致调用方误以为范围内无数据（静默数据丢失）。
    /// 引擎实现必须显式覆盖此方法，不能依赖默认实现。
    fn scan_raw(&self) -> PksResult<Vec<(Vec<u8>, Vec<u8>)>> {
        Err(crate::error::PksError::NotImplemented(format!(
            "{}: scan_raw not implemented",
            self.engine_name()
        )))
    }

    /// 范围扫描 [start, end)（默认返回 NotImplemented 错误，引擎必须覆盖）
    ///
    /// **警告**：未覆盖此方法的引擎会导致调用方误以为范围内无数据（静默数据丢失）。
    fn scan_range_raw(&self, _start: &[u8], _end: &[u8]) -> PksResult<Vec<(Vec<u8>, Vec<u8>)>> {
        Err(crate::error::PksError::NotImplemented(format!(
            "{}: scan_range_raw not implemented",
            self.engine_name()
        )))
    }

    /// 刷盘持久化
    fn flush(&self) -> PksResult<()>;

    /// 获取引擎名称（用于日志和调试）
    fn engine_name(&self) -> &str;
}
