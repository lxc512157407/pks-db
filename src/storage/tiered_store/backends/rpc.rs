//! RemoteBlockPersistence — 存算分离模式下计算节点侧的冷层后端
//!
//! 计算节点无本地持久化，冷块 evict 时通过 RPC 转发到存储节点落盘。
//! 读取时通过 RPC 从存储节点取回。
//!
//! ## 协议
//!
//! - write_block → `NodeRpcClient::remote_store_block(target, table, idx, warm_bytes)`
//!   返回的 handle = 存储节点分配的不透明 token（透传，计算节点不解析）
//! - read_block → `NodeRpcClient::remote_fetch_block(target, table, idx, handle)`
//!   返回 postcard bytes，本地反序列化为 WarmBlock
//! - delete_block → 转发（可选，存储节点侧可由 WAL truncate 回收）
//!
//! ## 与存储节点侧的关系
//!
//! 存储节点侧持有自己的 `BlockPersistence` 实现（通常 `SharedWalBlockPersistence`），
//! 在收到 `remote_store_block` 时调用本地实现的 write_block，返回其 handle。
//! 本后端只做"转发 + 反序列化"，不持有任何本地数据。

use std::sync::Arc;

use postcard::{from_bytes, to_allocvec};

use crate::distributed::remote_backend::NodeRpcClient;
use crate::distributed::types::NodeId;
use crate::error::{PksError, PksResult};
use crate::storage::tiered_store::{BlockHandle, BlockPersistence, WarmBlock};

/// 存算分离计算节点侧冷层后端。
pub struct RemoteBlockPersistence {
    rpc: Arc<dyn NodeRpcClient>,
    /// 目标存储节点 ID（单分片模式下即 Leader）
    target: NodeId,
}

impl RemoteBlockPersistence {
    pub fn new(rpc: Arc<dyn NodeRpcClient>, target: NodeId) -> Self {
        Self { rpc, target }
    }
}

impl BlockPersistence for RemoteBlockPersistence {
    fn write_block(
        &self,
        table: &str,
        block_idx: usize,
        warm_block: &WarmBlock,
    ) -> Result<BlockHandle, String> {
        let warm_bytes = to_allocvec(warm_block).map_err(|e| format!("serialize: {e}"))?;
        self.rpc
            .remote_store_block(self.target, table, block_idx, &warm_bytes)
            .map_err(|e| format!("remote_store_block: {e}"))
    }

    fn read_block(
        &self,
        table: &str,
        block_idx: usize,
        handle: &BlockHandle,
    ) -> Result<Option<WarmBlock>, String> {
        match self
            .rpc
            .remote_fetch_block(self.target, table, block_idx, handle)
        {
            Ok(bytes) => {
                if bytes.is_empty() {
                    return Ok(None);
                }
                match from_bytes::<WarmBlock>(&bytes) {
                    Ok(mut block) => {
                        block.last_access = Some(std::time::Instant::now());
                        Ok(Some(block))
                    }
                    Err(e) => Err(format!("deserialize: {e}")),
                }
            }
            // 存储节点返回 NotFound → 视为块已被 evict/truncate
            Err(PksError::TableNotFound(_)) => Ok(None),
            Err(e) => Err(format!("remote_fetch_block: {e}")),
        }
    }

    fn delete_block(
        &self,
        table: &str,
        block_idx: usize,
        _handle: &BlockHandle,
    ) -> Result<(), String> {
        // 块删除是优化，非必需——存储节点侧 WAL truncate 会回收。
        // 此处用 store_block 空 payload 作删除信号？不：保持简单，no-op。
        // 真正的删除由存储节点侧 SharedWal::truncate 统一管理。
        let _ = (table, block_idx);
        Ok(())
    }
}

/// 存储节点侧：收到 remote_store_block 后委托给本地 BlockPersistence。
///
/// 这个 helper 让 InMemoryRpc / gRPC handler 能复用同一逻辑：
/// 收到 warm_bytes → 反序列化 → 调本地 backend.write_block → 返回 handle。
pub fn serve_store_block(
    local: &dyn BlockPersistence,
    table: &str,
    block_idx: usize,
    warm_bytes: &[u8],
) -> PksResult<Vec<u8>> {
    let warm: WarmBlock =
        postcard::from_bytes(warm_bytes).map_err(|e| PksError::Internal(e.to_string()))?;
    local
        .write_block(table, block_idx, &warm)
        .map_err(PksError::Internal)
}

/// 存储节点侧：收到 remote_fetch_block 后委托给本地 BlockPersistence。
///
/// 返回 Some(bytes) 或空 Vec（表示块不在）。空 Vec 而非 Err，让计算节点侧
/// 区分"块不存在"与"RPC 失败"。
pub fn serve_fetch_block(
    local: &dyn BlockPersistence,
    table: &str,
    block_idx: usize,
    handle: &BlockHandle,
) -> PksResult<Vec<u8>> {
    match local
        .read_block(table, block_idx, handle)
        .map_err(PksError::Internal)?
    {
        Some(warm) => postcard::to_allocvec(&warm).map_err(|e| PksError::Internal(e.to_string())),
        None => Ok(Vec::new()),
    }
}
