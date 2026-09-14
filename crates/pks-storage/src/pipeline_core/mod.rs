//! PipeStage trait — 存储管道阶段抽象
//!
//! 设计原则：
//! - 洋葱模型：每个 Stage 包裹一个 inner StorageCore，可在读写前后插入逻辑
//! - 正交组合：WAL/Crypto/Compression 互相独立，可任意顺序叠加
//! - 透明代理：默认实现直接转发给 inner，Stage 只覆盖需要的方法
//!
//! 管道数据流：
//! ```text
//!   写入：put() → [WAL 记录] → [Crypto 加密] → [Compress 压缩] → Core 存储
//!   读取：get() → Core 读取 → [Compress 解压] → [Crypto 解密] → [WAL 无操作]
//! ```

pub mod builder;
pub mod compress;
pub mod crypto;
pub mod wal;

use pks_common::error::PksResult;
use pks_bitcask::core::StorageCore;

/// 管道阶段 trait — 标记可组合的存储层
///
/// 每个 PipeStage 实现可以：
/// 1. 在写入前变换数据（如加密、压缩）
/// 2. 在读取后反向变换（如解密、解压）
/// 3. 添加副作用（如 WAL 日志）
pub trait PipeStage: StorageCore {
    /// 正向变换：写入 Core 前处理 value
    fn forward(&self, value: &[u8]) -> PksResult<Vec<u8>> {
        Ok(value.to_vec())
    }

    /// 反向变换：从 Core 读取后处理 value
    fn backward(&self, value: &[u8]) -> PksResult<Vec<u8>> {
        Ok(value.to_vec())
    }

    /// 是否可逆（用于标记 WAL 等不可逆 Stage）
    ///
    /// 默认返回 true。WAL 等只记录日志的 Stage 应覆盖返回 false。
    /// Tier 2/3 占位：为可逆管道预留
    fn is_reversible(&self) -> bool {
        true
    }
}
#[cfg(test)]
mod wal_tests;
#[cfg(test)]
mod pipe_stage_tests;
