/// PKS-DB 自研 Bitcask 数据库引擎
///
/// 基于 emdb 设计思想自行实现，关键改进：
/// 1. 真正的 group commit（emdb 的 Group 退化为 OnEachFlush）
/// 2. Region-ready 分区架构
/// 3. overflow 退化（emdb 永不退化）
/// 4. ArcSwap 无锁 mmap 读取
///
/// 架构：Append-only Log + 内存哈希索引 + mmap 零拷贝读
use parking_lot::RwLock;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

pub use self::error::{EngineError, EngineResult};
pub(crate) use self::namespace::NamespaceRuntime;

mod delete;
mod direct_scan;
mod direct_scan_raw;
mod error;
mod fidx_worker;
mod field_query;
mod get;
mod insert;
mod namespace;
mod namespace_mgmt;
mod open;
mod scan;

use super::format;
use super::journal::SyncPolicy;
use super::region::RegionManager;
use super::vlog::VLogManager;

pub struct PksEngine {
    pub(crate) regions: RegionManager,
    pub(crate) vlog: VLogManager,
    pub(crate) namespaces: Arc<RwLock<HashMap<u16, Arc<NamespaceRuntime>>>>,
    pub(crate) namespace_names: RwLock<HashMap<String, u16>>,
    pub(crate) next_ns_id: AtomicU64,
    #[allow(dead_code)]
    sync_policy: SyncPolicy,
    #[allow(dead_code)]
    path: Option<PathBuf>,
    fidx_sender: std::sync::mpsc::SyncSender<(u16, fidx_worker::FidxMsg)>,
    _fidx_worker: Option<std::thread::JoinHandle<()>>,
}

impl Drop for PksEngine {
    fn drop(&mut self) {
        let _ = self.fidx_sender.send((0, fidx_worker::FidxMsg::Shutdown));
    }
}

impl PksEngine {
    #[inline]
    pub(crate) fn key_at_offset(&self, offset: u64, ns_id: u16) -> Option<Vec<u8>> {
        self.read_kv_at(offset, ns_id).ok().map(|(k, _)| k)
    }

    #[inline]
    pub(crate) fn read_kv_at(
        &self,
        payload_offset: u64,
        expected_ns: u16,
    ) -> EngineResult<(Vec<u8>, Vec<u8>)> {
        let header_size = 1 + 2 + 2;
        let initial_read = header_size + 256 + 4 + 4096;

        self.regions
            .read_zero_copy(payload_offset, initial_read, |slice| {
                if slice.len() < header_size {
                    return None;
                }
                let tag = slice[0];
                let record_type = tag & !format::TAG_ENCRYPTED_BIT;
                if record_type != format::TAG_INSERT {
                    return None;
                }
                let ns_id = u16::from_le_bytes([slice[1], slice[2]]);
                if ns_id != expected_ns {
                    return None;
                }
                let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;
                let key_end = header_size + key_len;
                if slice.len() < key_end + 4 {
                    return None;
                }
                let key = slice[header_size..key_end].to_vec();
                let value_len = u32::from_le_bytes([
                    slice[key_end],
                    slice[key_end + 1],
                    slice[key_end + 2],
                    slice[key_end + 3],
                ]) as usize;
                let value_end = key_end + 4 + value_len;
                if slice.len() < value_end {
                    return None;
                }
                let value = slice[key_end + 4..value_end].to_vec();
                Some((key, value))
            })
            .map_err(EngineError::Io)?
            .ok_or(EngineError::KeyNotFound)
    }

    /// 零拷贝快速路径：从 slice 中解析 VLog 引用并读取值
    ///
    /// 返回 Some(result) 表示成功解析，None 表示 slice 数据不完整需回退
    fn zero_copy_vlog_value(
        &self,
        slice: &[u8],
        header_size: usize,
        key_len: usize,
    ) -> Option<Option<Vec<u8>>> {
        let vlog_ref_start = header_size + key_len;
        let vlog_ref_end = vlog_ref_start + 10;
        if slice.len() < vlog_ref_end {
            return None;
        }
        let vlog_segment = u16::from_le_bytes([slice[vlog_ref_start], slice[vlog_ref_start + 1]]);
        let vlog_offset = u32::from_le_bytes([
            slice[vlog_ref_start + 2],
            slice[vlog_ref_start + 3],
            slice[vlog_ref_start + 4],
            slice[vlog_ref_start + 5],
        ]);
        let vlog_value_len = u32::from_le_bytes([
            slice[vlog_ref_start + 6],
            slice[vlog_ref_start + 7],
            slice[vlog_ref_start + 8],
            slice[vlog_ref_start + 9],
        ]);
        let vref = super::vlog::VLogRef {
            segment_id: vlog_segment,
            offset: vlog_offset,
            value_len: vlog_value_len,
        };
        Some(self.vlog.read(&vref).ok())
    }

    /// 零拷贝快速路径：从 slice 中解析内联普通值
    ///
    /// 返回 Some(result) 表示成功解析，None 表示 slice 数据不完整需回退
    fn zero_copy_inline_value(
        &self,
        slice: &[u8],
        header_size: usize,
        key_len: usize,
    ) -> Option<Option<Vec<u8>>> {
        let value_len_offset = header_size + key_len;
        let value_start = value_len_offset + 4;
        if slice.len() < value_start {
            return None;
        }
        let value_len = u32::from_le_bytes([
            slice[value_len_offset],
            slice[value_len_offset + 1],
            slice[value_len_offset + 2],
            slice[value_len_offset + 3],
        ]) as usize;
        if value_len == 0 {
            return Some(Some(Vec::new()));
        }
        let value_end = value_start + value_len;
        if slice.len() >= value_end {
            Some(Some(slice[value_start..value_end].to_vec()))
        } else {
            None
        }
    }

    /// 回退路径：通过普通 I/O 解析 VLog 引用并读取值
    fn fallback_vlog_value(
        &self,
        payload_offset: u64,
        header_size: usize,
        key_len: usize,
    ) -> EngineResult<Option<Vec<u8>>> {
        let vlog_ref_start = header_size + key_len;
        let vlog_ref = self
            .regions
            .read_at(payload_offset + vlog_ref_start as u64, 10)?;
        let vlog_segment = u16::from_le_bytes([vlog_ref[0], vlog_ref[1]]);
        let vlog_offset = u32::from_le_bytes([vlog_ref[2], vlog_ref[3], vlog_ref[4], vlog_ref[5]]);
        let vlog_value_len =
            u32::from_le_bytes([vlog_ref[6], vlog_ref[7], vlog_ref[8], vlog_ref[9]]);
        let vref = super::vlog::VLogRef {
            segment_id: vlog_segment,
            offset: vlog_offset,
            value_len: vlog_value_len,
        };
        Ok(self.vlog.read(&vref).ok())
    }

    /// 回退路径：通过普通 I/O 读取内联普通值
    fn fallback_inline_value(
        &self,
        payload_offset: u64,
        header_size: usize,
        key_len: usize,
    ) -> EngineResult<Option<Vec<u8>>> {
        let value_len_offset = header_size + key_len;
        let value_len_buf = self
            .regions
            .read_at(payload_offset + value_len_offset as u64, 4)?;
        let value_len = u32::from_le_bytes(value_len_buf.as_slice().try_into().unwrap()) as usize;
        if value_len == 0 {
            return Ok(Some(Vec::new()));
        }
        let value_start = value_len_offset + 4;
        let value = self
            .regions
            .read_at(payload_offset + value_start as u64, value_len)?;
        Ok(Some(value))
    }

    /// 读取指定偏移处的值（零拷贝快速路径 + 回退路径）
    #[inline]
    pub(crate) fn read_value_at(
        &self,
        payload_offset: u64,
        expected_ns: u16,
    ) -> EngineResult<Option<Vec<u8>>> {
        let header_size = 1 + 2 + 2;
        let initial_read = header_size + 256 + 4 + 4096;
        let result = self
            .regions
            .read_zero_copy(payload_offset, initial_read, |slice| {
                if slice.len() < header_size {
                    return None;
                }
                let record_type = slice[0] & !format::TAG_ENCRYPTED_BIT;
                if u16::from_le_bytes([slice[1], slice[2]]) != expected_ns {
                    return None;
                }
                let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;
                if record_type == format::TAG_VLOG_INSERT {
                    return self.zero_copy_vlog_value(slice, header_size, key_len);
                }
                if record_type != format::TAG_INSERT {
                    return None;
                }
                self.zero_copy_inline_value(slice, header_size, key_len)
            })
            .ok()
            .flatten();
        if let Some(value) = result {
            return Ok(value);
        }
        self.read_value_fallback(payload_offset, header_size)
    }

    /// 回退路径：零拷贝读取失败时，通过普通 I/O 逐步读取值
    fn read_value_fallback(
        &self,
        payload_offset: u64,
        header_size: usize,
    ) -> EngineResult<Option<Vec<u8>>> {
        let header = self.regions.read_at(payload_offset, header_size)?;
        let record_type = header[0] & !format::TAG_ENCRYPTED_BIT;
        if record_type == format::TAG_VLOG_INSERT {
            let key_len = u16::from_le_bytes([header[3], header[4]]) as usize;
            return self.fallback_vlog_value(payload_offset, header_size, key_len);
        }
        if record_type != format::TAG_INSERT {
            return Ok(None);
        }
        let key_len = u16::from_le_bytes([header[3], header[4]]) as usize;
        self.fallback_inline_value(payload_offset, header_size, key_len)
    }

    pub fn count(&self, ns_name: &str) -> EngineResult<u64> {
        let ns = self.get_ns_runtime(ns_name)?;
        Ok(ns.record_count.load(std::sync::atomic::Ordering::Acquire))
    }

    pub fn record_count(&self, ns_name: &str) -> EngineResult<u64> {
        self.count(ns_name)
    }

    pub fn flush(&self) -> EngineResult<()> {
        // A35: flush before sync CAMAL batch/flush params
        self.sync_camal_writer_params();

        self.regions.sync()?;
        self.vlog.sync()?;
        Ok(())
    }

    /// A35: sync CAMAL batch_buffer/flush_interval to JournalWriter
    fn sync_camal_writer_params(&self) {
        if let Some(params) = crate::storage::camal_tuner::get_latest_camal_params() {
            let batch_bytes = params.batch_buffer_kb as usize * 1024;
            let batch_count = (batch_bytes / 256).clamp(64, 8192);
            let flush_interval_ms = params.flush_interval_ms as u64;
            for meta in self.regions.metas() {
                if let Some(journal) = self.regions.get_journal(meta.id) {
                    if let Ok(mut writer) = journal.writer.lock() {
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
                let mut writer = journal.writer.lock().unwrap();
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
            "CAMAL 配置已应用到 {} 个 region",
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

    pub fn region_count(&self) -> usize {
        self.regions.metas().len()
    }

    /// 已封存 Region 数量（GC 触发依据）
    pub fn sealed_region_count(&self) -> usize {
        self.regions
            .metas()
            .iter()
            .filter(|m| m.state == super::region::RegionState::Sealed)
            .count()
    }

    pub fn compact(&self) -> EngineResult<()> {
        self.regions.sync()?;

        let nss = self.namespaces.read();
        let all_records = self.regions.recovery_scan()?;
        let mut latest: HashMap<(u16, Vec<u8>), Vec<u8>> = HashMap::new();

        for (payload, _) in &all_records {
            if let Ok(record) = format::decode_record(payload) {
                match record {
                    format::Record::Insert {
                        ns_id, key, value, ..
                    } => {
                        latest.insert((ns_id, key.to_vec()), value.to_vec());
                    }
                    format::Record::Remove { ns_id, key } => {
                        latest.remove(&(ns_id, key.to_vec()));
                    }
                    _ => {}
                }
            }
        }

        drop(nss);

        for ((ns_id, key), value) in latest {
            if let Some(ns) = self.namespaces.read().get(&ns_id) {
                let _ = self.insert(&ns.name, &key, &value);
            }
        }

        Ok(())
    }
}
