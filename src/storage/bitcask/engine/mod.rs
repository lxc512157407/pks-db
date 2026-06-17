/// PKS-DB 自研 Bitcask 数据库引擎
///
/// 基于 emdb 设计思想自行实现，关键改进：
/// 1. 真正的 group commit（emdb 的 Group 退化为 OnEachFlush）
/// 2. Region-ready 分区架构
/// 3. overflow 退化（emdb 永不退化）
/// 4. ArcSwap 无锁 mmap 读取
///
/// 论文支撑: Sheehy, J. & Smith, D. (2010). "Bitcask: A Log-Structured Hash Table
/// for Fast Key/Value Data". Riak.
///
/// 架构：Append-only Log + 内存哈希索引 + mmap 零拷贝读
use parking_lot::RwLock;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::Arc;

pub use self::error::{EngineError, EngineResult};
pub(crate) use self::namespace::NamespaceRuntime;

/// C6 修复：read_kv_at 两阶段读取的中间结果
///
/// - Done：第一阶段的 probe_read 已经足够覆盖整个 value，直接返回结果
/// - NeedRetry：value 超过 probe_read，需要用真实长度重试
enum EitherReadResult {
    Done((Vec<u8>, Vec<u8>)),
    NeedRetry(usize),
}

/// A62: ZoneMap 策略学习统计
///
/// 记录两种策略的性能采样，用于在线学习最佳切换阈值
#[derive(Debug, Clone)]
pub struct ZoneMapStrategyStats {
    /// 倒排索引路径的平均耗时（微秒/匹配行）
    pub inverted_avg_us_per_row: f32,
    /// ZoneMap 扫描路径的平均耗时（微秒/扫描行）
    pub zonemap_avg_us_per_row: f32,
    /// 采样次数（用于平滑更新）
    pub samples: u32,
}

impl Default for ZoneMapStrategyStats {
    fn default() -> Self {
        Self {
            // 初始假设：倒排 10us/行，ZoneMap 1us/行
            // 即 10% 匹配率时两者相当，初始阈值设 0.3 偏保守
            inverted_avg_us_per_row: 10.0,
            zonemap_avg_us_per_row: 1.0,
            samples: 0,
        }
    }
}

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
mod value_reader;

use super::format;
use super::journal::SyncPolicy;
use super::region::RegionManager;
use super::vlog::VLogManager;
use crate::storage::secure_record::provider_utils::clear_encrypted_tag;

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
    /// A62: ZoneMap 自适应阈值学习器
    ///
    /// 当前最佳 ZoneMap 扫描阈值（匹配率超过该值时用 ZoneMap 纯扫描）
    /// 范围 [0.05, 0.8]，初始 0.3（30% 匹配率触发切换）
    /// 用 AtomicU32 存储 f32 的位模式（AtomicF32 不是标准库类型）
    pub(crate) zone_map_threshold: std::sync::atomic::AtomicU32,
    /// A62: 策略切换统计（用于在线学习调整阈值）
    /// 记录两种策略的相对性能采样，平滑更新阈值
    pub(crate) zone_map_stats: std::sync::Mutex<ZoneMapStrategyStats>,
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
        // C6 修复：不再假设 value 不超过 4096 字节。
        // 第一次读取足够大的范围以解析 header + key + value_len；
        // 如果 value 实际更长，则用真实长度重试。
        let probe_read = header_size + 256 + 4 + 4096;

        // 第一阶段：探测读取，解析 header 和 value_len
        let retry_info: Option<EitherReadResult> = self
            .regions
            .read_zero_copy(payload_offset, probe_read, |slice| {
                if slice.len() < header_size {
                    return None;
                }
                let tag = slice[0];
                let record_type = clear_encrypted_tag(tag);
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
                let value_len = u32::from_le_bytes([
                    slice[key_end],
                    slice[key_end + 1],
                    slice[key_end + 2],
                    slice[key_end + 3],
                ]) as usize;
                let value_end = key_end + 4 + value_len;
                // 如果当前 slice 足够覆盖整个 value，直接返回结果
                if slice.len() >= value_end {
                    let key = slice[header_size..key_end].to_vec();
                    let value = slice[key_end + 4..value_end].to_vec();
                    return Some(EitherReadResult::Done((key, value)));
                }
                // C6: value 超过 probe_read，返回需要重试的真实长度
                Some(EitherReadResult::NeedRetry(value_end))
            })
            .map_err(EngineError::Io)?;

        // 第二阶段：如果需要重试，用真实长度重新读取
        match retry_info {
            Some(EitherReadResult::Done(kv)) => Ok(kv),
            Some(EitherReadResult::NeedRetry(needed_len)) => {
                self.regions
                    .read_zero_copy(payload_offset, needed_len, |slice| {
                        let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;
                        let key_end = header_size + key_len;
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
                        let key = slice[header_size..key_end].to_vec();
                        let value = slice[key_end + 4..value_end].to_vec();
                        Some((key, value))
                    })
                    .map_err(EngineError::Io)?
                    .ok_or(EngineError::KeyNotFound)
            }
            None => Err(EngineError::KeyNotFound),
        }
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
                if let Ok(mut writer) = journal.writer.lock() {
                    // memtable_size 对应 batch 缓冲区大小
                    writer.batch_max_bytes = memtable_size;
                    // batch_count 对应单批次最大记录数
                    writer.batch_max_count = batch_count;
                    // flush_interval 对应刷盘间隔
                    writer.flush_interval_ms = flush_interval_ms;
                }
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
