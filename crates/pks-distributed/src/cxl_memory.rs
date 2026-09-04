//! CXL 内存池化（Phase 4）
//!
//! 借鉴 PolarDB PolarCXLMem (SIGMOD 2025 工业赛道最佳论文)，
//! 将内存从计算节点剥离为独立池化资源，实现内存的弹性扩展。
//!
//! ## 设计动机
//!
//! Phase 3 实现存算分离（计算节点无状态），但内存仍绑定在计算节点本地。
//! Phase 4 进一步将内存池化：
//! ```text
//!   Phase 3:                    Phase 4:
//!   ┌──────────┐               ┌──────────┐     ┌─────────────┐
//!   │ Compute  │               │ Compute  │     │ CXL Memory  │
//!   │ Node     │               │ Node     │ ←──→ │ Pool        │
//!   │ (stateless│               │ (stateless│     │ (shared DRAM│
//!   │  + local │               │  + remote│     │  via CXL)  │
//!   │  memory) │               │  memory) │     └─────────────┘
//!   └──────────┘               └──────────┘
//! ```
//!
//! ## 核心优势
//!
//! 1. **内存独立弹性扩展**：内存池可独立于计算节点扩容/缩容
//! 2. **资源共享**：多个计算节点共享同一内存池，提高内存利用率
//! 3. **成本降低**：CXL 内存成本低于本地 DRAM，存储成本进一步降低
//! 4. **故障域隔离**：计算节点宕机不丢失内存数据（内存池持久化）
//!
//! ## Feature 门控
//!
//! 本模块受 `experimental-cxl` feature 控制。关闭时（默认）不编译进二进制，
//! 避免生产环境携带未使用的骨架代码。

use std::collections::HashMap;
use std::sync::Arc;

use parking_lot::RwLock;

/// CXL 内存区域标识
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CxlRegionId(pub u64);

/// CXL 内存池配置
#[derive(Debug, Clone)]
pub struct CxlPoolConfig {
    /// 内存池总容量（字节）
    pub total_capacity: u64,
    /// 单块分配粒度（字节，对齐到 256B）
    pub block_size: usize,
    /// 是否启用持久化（宕机后内存数据不丢失）
    pub persistent: bool,
    /// 内存访问延迟模型（用于查询优化器成本估算）
    pub latency_ns: u64,
}

impl Default for CxlPoolConfig {
    fn default() -> Self {
        Self {
            total_capacity: 16 * 1024 * 1024 * 1024, // 16 GB
            block_size: 256,
            persistent: false,
            latency_ns: 200, // CXL 2.0 约 200ns
        }
    }
}

/// CXL 内存块描述
#[derive(Debug, Clone)]
pub struct CxlBlock {
    /// 块 ID（在池内唯一）
    pub block_id: CxlRegionId,
    /// 偏移量（从区域起始地址的字节偏移）
    pub offset: u64,
    /// 块大小（字节）
    pub size: usize,
    /// 所属租户（计算节点 ID）
    pub tenant: u64,
    /// 是否已分配
    pub allocated: bool,
}

/// CXL 内存池
///
/// 管理远程 CXL 内存的分配/释放/迁移。
/// Phase 4 骨架实现：基于内存 Vec 模拟，实际部署时替换为真实 CXL 驱动。
pub struct CxlMemoryPool {
    config: CxlPoolConfig,
    /// 已分配块（block_id → block）
    blocks: RwLock<HashMap<CxlRegionId, CxlBlock>>,
    /// 空闲块列表（offset, size）
    free_list: RwLock<Vec<(u64, usize)>>,
    /// 下一个块 ID
    next_block_id: std::sync::atomic::AtomicU64,
    /// 已用容量（字节）
    used_bytes: std::sync::atomic::AtomicU64,
}

impl CxlMemoryPool {
    /// 创建 CXL 内存池
    pub fn new(config: CxlPoolConfig) -> Self {
        Self {
            config: config.clone(),
            blocks: RwLock::new(HashMap::new()),
            free_list: RwLock::new(vec![(0, config.total_capacity as usize)]),
            next_block_id: std::sync::atomic::AtomicU64::new(1),
            used_bytes: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// 从配置创建（默认 16GB）
    pub fn with_default() -> Self {
        Self::new(CxlPoolConfig::default())
    }

    /// 分配一块 CXL 内存
    ///
    /// 返回 `CxlRegionId`，调用方通过该 ID 读写内存。
    pub fn allocate(&self, size: usize, tenant: u64) -> Option<CxlRegionId> {
        let aligned = size.div_ceil(self.config.block_size) * self.config.block_size;
        // 🔴-18.78 修复：全局锁序约定——blocks 在 free_list 之前获取。
        // 原实现 free_list→blocks（L121→L132），free() 是 blocks→free_list（L147→L152），
        // 形成 AB-BA 死锁。现与 free() 一致：先 blocks 后 free_list。
        let mut blocks = self.blocks.write();
        let mut free = self.free_list.write();
        for (i, (offset, free_size)) in free.iter_mut().enumerate() {
            if *free_size >= aligned {
                let block_id = CxlRegionId(
                    self.next_block_id
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed),
                );
                let block = CxlBlock {
                    block_id,
                    offset: *offset,
                    size: aligned,
                    tenant,
                    allocated: true,
                };
                blocks.insert(block_id, block);
                *offset += aligned as u64;
                *free_size -= aligned;
                if *free_size == 0 {
                    free.remove(i);
                }
                self.used_bytes
                    .fetch_add(aligned as u64, std::sync::atomic::Ordering::Relaxed);
                return Some(block_id);
            }
        }
        None
    }

    /// 释放 CXL 内存块
    pub fn free(&self, block_id: CxlRegionId) -> bool {
        let mut blocks = self.blocks.write();
        let block = match blocks.remove(&block_id) {
            Some(b) => b,
            None => return false,
        };
        let mut free = self.free_list.write();
        free.push((block.offset, block.size));
        self.used_bytes
            .fetch_sub(block.size as u64, std::sync::atomic::Ordering::Relaxed);
        // 简单合并：按偏移排序（生产环境应做区间合并）
        free.sort_by_key(|(offset, _)| *offset);
        true
    }

    /// 读取 CXL 内存块内容（模拟）
    pub fn read(&self, block_id: CxlRegionId, buf: &mut [u8]) -> bool {
        let blocks = self.blocks.read();
        let block = match blocks.get(&block_id) {
            Some(b) if b.allocated => b,
            _ => return false,
        };
        // Phase 4 骨架：模拟读取（实际通过 CXL 驱动访问远程内存）
        let len = buf.len().min(block.size);
        buf[..len].fill(0xFF);
        true
    }

    /// 写入 CXL 内存块内容（模拟）
    pub fn write(&self, block_id: CxlRegionId, data: &[u8]) -> bool {
        let blocks = self.blocks.read();
        let block = match blocks.get(&block_id) {
            Some(b) if b.allocated => b,
            _ => return false,
        };
        if data.len() > block.size {
            return false;
        }
        // Phase 4 骨架：模拟写入
        let _ = data;
        true
    }

    /// 内存池使用率（0.0 ~ 1.0）
    pub fn utilization(&self) -> f64 {
        let used = self.used_bytes.load(std::sync::atomic::Ordering::Relaxed);
        used as f64 / self.config.total_capacity as f64
    }

    /// 剩余容量
    pub fn available(&self) -> u64 {
        self.config.total_capacity - self.used_bytes.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// 块数统计
    pub fn stats(&self) -> (usize, usize) {
        let blocks = self.blocks.read();
        (blocks.len(), blocks.len())
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// RemoteMemoryBackend — 基于 CXL 内存池的 StorageBackend（骨架）
// ────────────────────────────────────────────────────────────────────────────────

use crate::error::PksResult;
use crate::storage::pks_backend::StorageBackend;

/// 基于 CXL 内存池的存储后端（骨架）
///
/// Phase 4 目标：将热数据块（PaxBlock）放在 CXL 远程内存中，
/// 计算节点通过 CXL 协议直接访问，无需经过网络 RPC。
///
/// 当前为骨架实现，仅演示内存池分配/释放流程。
pub struct RemoteMemoryBackend {
    inner: Arc<dyn StorageBackend>,
    /// CXL 池直连预留（当前经 inner 后端间接访问；骨架实现）
    #[allow(dead_code)]
    pool: Arc<CxlMemoryPool>,
    /// 表名 → CXL 块映射（骨架：仅元数据，实际数据在 pool 中）
    table_blocks: RwLock<HashMap<String, Vec<CxlRegionId>>>,
}

impl RemoteMemoryBackend {
    pub fn new(inner: Arc<dyn StorageBackend>, pool: Arc<CxlMemoryPool>) -> Self {
        Self {
            inner,
            pool,
            table_blocks: RwLock::new(HashMap::new()),
        }
    }

    /// 将表数据提升到 CXL 内存池（从本地 DRAM 迁移）
    pub fn promote_to_cxl(&self, table: &str) -> PksResult<()> {
        // Phase 4 完整实现：扫描本地热数据 → 写入 CXL 内存池 → 更新映射
        tracing::info!(table = table, "promote_to_cxl（骨架：仅记录元数据）");
        self.table_blocks
            .write()
            .insert(table.to_string(), Vec::new());
        Ok(())
    }

    /// 将表数据降级回本地 DRAM
    pub fn demote_to_local(&self, table: &str) -> PksResult<()> {
        self.table_blocks.write().remove(table);
        Ok(())
    }
}

impl StorageBackend for RemoteMemoryBackend {
    fn as_any(&self) -> &dyn std::any::Any {
        self.inner.as_any()
    }
    fn open(&self, path: &std::path::Path) -> PksResult<()> {
        self.inner.open(path)
    }
    fn create_table(&self, def: &crate::entity::EntityDef) -> PksResult<()> {
        self.inner.create_table(def)
    }
    fn drop_table(&self, table: &str) -> PksResult<()> {
        self.inner.drop_table(table)
    }
    fn insert_binary(
        &self,
        table: &str,
        key: i64,
        data: &[crate::storage::pks_backend::CompactValue],
    ) -> PksResult<()> {
        self.inner.insert_binary(table, key, data)
    }
    fn insert_many_binary(
        &self,
        table: &str,
        rows: &[(i64, &[crate::storage::pks_backend::CompactValue])],
    ) -> PksResult<()> {
        self.inner.insert_many_binary(table, rows)
    }
    fn replace_binary(
        &self,
        table: &str,
        key: i64,
        data: &[crate::storage::pks_backend::CompactValue],
    ) -> PksResult<()> {
        self.inner.replace_binary(table, key, data)
    }
    fn get_raw(&self, table: &str, key: i64) -> PksResult<Option<Arc<Vec<u8>>>> {
        self.inner.get_raw(table, key)
    }
    fn get(
        &self,
        table: &str,
        key: i64,
    ) -> PksResult<Option<Arc<crate::storage::pks_backend::Row>>> {
        self.inner.get(table, key)
    }
    fn update_binary(
        &self,
        table: &str,
        key: i64,
        data: &[crate::storage::pks_backend::CompactValue],
    ) -> PksResult<()> {
        self.inner.update_binary(table, key, data)
    }
    fn update(
        &self,
        table: &str,
        key: i64,
        values: std::collections::HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        self.inner.update(table, key, values)
    }
    fn update_atomic(
        &self,
        table: &str,
        key: i64,
        values: &std::collections::HashMap<String, serde_json::Value>,
    ) -> PksResult<()> {
        self.inner.update_atomic(table, key, values)
    }
    fn delete_binary(&self, table: &str, key: i64) -> PksResult<()> {
        self.inner.delete_binary(table, key)
    }
    fn scan_raw(&self, table: &str) -> PksResult<Vec<(i64, Vec<u8>)>> {
        self.inner.scan_raw(table)
    }
    fn scan(&self, table: &str) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
        self.inner.scan(table)
    }
    fn scan_projected(
        &self,
        table: &str,
        fields: &[String],
    ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
        self.inner.scan_projected(table, fields)
    }
    fn scan_filtered(
        &self,
        table: &str,
        filter: &std::collections::HashMap<String, serde_json::Value>,
    ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
        self.inner.scan_filtered(table, filter)
    }
    fn scan_range(
        &self,
        table: &str,
        start: i64,
        end: i64,
    ) -> PksResult<Vec<crate::storage::pks_backend::Row>> {
        self.inner.scan_range(table, start, end)
    }
    fn count(&self, table: &str) -> PksResult<u64> {
        self.inner.count(table)
    }
    fn flush(&self) -> PksResult<()> {
        self.inner.flush()
    }
    fn begin(&self, table: &str) -> PksResult<crate::storage::pks_backend::Transaction> {
        self.inner.begin(table)
    }
    fn commit(&self, table: &str) -> PksResult<()> {
        self.inner.commit(table)
    }
    fn rollback(&self, table: &str) -> PksResult<()> {
        self.inner.rollback(table)
    }
}

// ────────────────────────────────────────────────────────────────────────────────
// 测试
// ────────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cxl_pool_allocate_and_free() {
        let pool = CxlMemoryPool::new(CxlPoolConfig {
            total_capacity: 4096,
            block_size: 256,
            persistent: false,
            latency_ns: 200,
        });

        let id1 = pool.allocate(1024, 1).unwrap();
        let _id2 = pool.allocate(2048, 1).unwrap();
        assert_eq!(pool.available(), 4096 - 1024 - 2048);

        pool.free(id1);
        assert_eq!(pool.available(), 4096 - 2048);

        let (used_blocks, _) = pool.stats();
        assert_eq!(used_blocks, 1);
    }

    #[test]
    fn cxl_pool_exhaustion() {
        let pool = CxlMemoryPool::new(CxlPoolConfig {
            total_capacity: 512,
            block_size: 256,
            persistent: false,
            latency_ns: 200,
        });

        let id1 = pool.allocate(256, 1).unwrap();
        let id2 = pool.allocate(256, 1).unwrap();
        assert!(pool.allocate(256, 1).is_none());

        pool.free(id1);
        assert!(pool.allocate(128, 1).is_some());

        let mut buf = [0u8; 256];
        assert!(pool.read(id2, &mut buf));
        assert!(pool.write(id2, b"hello"));
    }

    #[test]
    fn cxl_pool_utilization() {
        let pool = CxlMemoryPool::with_default();
        assert_eq!(pool.utilization(), 0.0);

        let id = pool.allocate(1024 * 1024, 1).unwrap();
        assert!(pool.utilization() > 0.0);
        assert!(pool.utilization() < 1.0);

        pool.free(id);
        assert_eq!(pool.utilization(), 0.0);
    }
}
