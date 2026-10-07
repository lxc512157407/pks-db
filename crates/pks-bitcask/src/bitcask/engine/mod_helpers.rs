//! PksEngine 的 CAMAL 调优与配置辅助方法
//!
//! 从 engine/mod.rs 拆分而来，包含：
//! - CAMAL 参数同步与应用（sync_camal_writer_params / apply_camal_config）
//! - Region 阈值与刷盘配置的读写（set/get_max_region_bytes, set/get_flush_interval_ms）
//! - Region 计数查询（region_count / sealed_region_count）
//!
//! 设计原因：这些方法均围绕"运行时配置调优"这一职责，
//! 与 mod.rs 中的核心读写路径（read_kv_at / count / flush / compact）分离，
//! 使 mod.rs 聚焦于数据访问，本文件聚焦于配置调优。

use super::error::EngineResult;
use crate::bitcask::region::RegionState;

impl super::PksEngine {
    /// D3：注入实例级 CAMAL 缓存（由 executor 经 StorageBackend::set_camal_cache 调用）。
    /// 同时转发给 regions（RegionManager 的 sync_camal_region_size 也需读取）。
    pub(crate) fn set_camal_cache(
        &self,
        cache: std::sync::Arc<crate::camal_tuner::CamalParamsCache>,
    ) {
        let _ = self.camal_cache.set(std::sync::Arc::clone(&cache));
        let _ = self.regions.camal_cache.set(cache);
    }

    /// A35: sync CAMAL batch_buffer/flush_interval to JournalWriter
    ///
    /// flush 前调用，将 CAMAL tuner 最新计算的参数同步到所有 region 的 JournalWriter。
    pub(super) fn sync_camal_writer_params(&self) {
        if let Some(params) = self
            .camal_cache
            .get()
            .and_then(|c| c.get_latest_camal_params())
        {
            let batch_bytes = params.batch_buffer_kb as usize * 1024;
            let batch_count = (batch_bytes / 256).clamp(64, 8192);
            let flush_interval_ms = params.flush_interval_ms;
            for meta in self.regions.metas() {
                if let Some(journal) = self.regions.get_journal(meta.id) {
                    {
                        let mut writer = journal.writer.write();
                        let needs_update = writer.batch_max_bytes != batch_bytes
                            || writer.batch_max_count != batch_count
                            || writer.flush_interval_ms != flush_interval_ms;
                        if needs_update {
                            writer.batch_max_bytes = batch_bytes;
                            writer.batch_max_count = batch_count;
                            writer.flush_interval_ms = flush_interval_ms;
                        }
                    }
                }
            }
        }
    }

    /// 应用 CAMAL 调优参数到所有 region 的 JournalWriter
    pub fn apply_camal_config(
        &self,
        memtable_size: usize,
        batch_count: usize,
        flush_interval_ms: u64,
    ) -> EngineResult<()> {
        for meta in self.regions.metas() {
            if let Some(journal) = self.regions.get_journal(meta.id) {
                let mut writer = journal.writer.write();
                // memtable_size 对应 batch 缓冲区大小
                writer.batch_max_bytes = memtable_size;
                // batch_count 对应单批次最大记录数
                writer.batch_max_count = batch_count;
                // flush_interval 对应刷盘间隔
                writer.flush_interval_ms = flush_interval_ms;
            }
        }
        tracing::info!(
            memtable_size,
            batch_count,
            flush_interval_ms,
            "CAMAL config applied to {} regions",
            self.regions.metas().len()
        );
        Ok(())
    }

    /// 设置 Region 封存阈值（bytes），供 CAMAL 调优使用
    pub fn set_max_region_bytes(&self, bytes: u64) {
        self.regions
            .max_region_bytes
            .store(bytes, std::sync::atomic::Ordering::Release);
    }

    /// 读取当前 Region 封存阈值（bytes）
    pub fn max_region_bytes(&self) -> u64 {
        self.regions
            .max_region_bytes
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// 设置 Journal 刷盘间隔（毫秒）
    pub fn set_flush_interval_ms(&self, ms: u64) {
        for meta in self.regions.metas() {
            if let Some(journal) = self.regions.get_journal(meta.id) {
                let mut writer = journal.writer.write();
                writer.flush_interval_ms = ms;
            }
        }
    }

    /// 应用 [bitcask].batch_buffer_kb 配置基线到所有 region（2026-09-05 接线）。
    /// kb=0 视为未配置跳过（round26 边界口径）；CAMAL 调参器激活后其调参
    /// 结果继续拥有运行时覆盖权（sync_camal_writer_params），配置值 = 启动
    /// 基线（对齐 max_entries"管理员覆盖 > 调参基线"的反向：调参优先）。
    pub fn set_batch_buffer_kb(&self, kb: u64) {
        if kb == 0 {
            return;
        }
        let batch_bytes = (kb as usize).saturating_mul(1024);
        let batch_count = (batch_bytes / 256).clamp(64, 8192);
        for meta in self.regions.metas() {
            if let Some(journal) = self.regions.get_journal(meta.id) {
                let mut writer = journal.writer.write();
                writer.batch_max_bytes = batch_bytes;
                writer.batch_max_count = batch_count;
            }
        }
    }

    /// 读取当前 Journal 刷盘间隔（毫秒），取 active region 的值
    pub fn flush_interval_ms(&self) -> u64 {
        for meta in self.regions.metas() {
            if meta.state != RegionState::Sealed
                && let Some(journal) = self.regions.get_journal(meta.id)
            {
                let writer = journal.writer.write();
                return writer.flush_interval_ms;
            }
        }
        0
    }

    pub fn region_count(&self) -> usize {
        self.regions.metas().len()
    }

    /// 已封存 Region 数量（GC 触发依据）
    pub fn sealed_region_count(&self) -> usize {
        self.regions
            .metas()
            .iter()
            .filter(|m| m.state == RegionState::Sealed)
            .count()
    }
}
