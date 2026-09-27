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
use std::sync::Arc;
use std::sync::atomic::AtomicU64;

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
mod direct_scan_helpers;
mod direct_scan_raw;
mod error;
#[cfg(test)]
mod error_more_tests;
mod field_query;
#[cfg(test)]
mod field_query_more_tests;
mod get;
mod insert;
mod mod_helpers;
#[cfg(test)]
mod mod_helpers_tests;
#[cfg(test)]
mod direct_scan_more_tests;
#[cfg(test)]
mod open_recovery_tests;
#[cfg(test)]
mod open_ephemeral_tests;
#[cfg(test)]
mod namespace_mgmt_tests;
#[cfg(test)]
mod scan_iter_tests;
#[cfg(test)]
mod insert_many_tests;
#[cfg(test)]
mod value_reader_paths_tests;
mod namespace;
mod namespace_mgmt;
mod open;
mod scan;
mod value_reader;

use super::format;
use super::region::RegionManager;
use super::vlog::VLogManager;
use crate::secure_record::provider_utils::clear_encrypted_tag;

pub struct PksEngine {
    pub regions: RegionManager,
    pub(crate) vlog: VLogManager,
    pub(crate) namespaces: Arc<RwLock<HashMap<u16, Arc<NamespaceRuntime>>>>,
    pub(crate) namespace_names: RwLock<HashMap<String, u16>>,
    /// plan47 W3（GET 0.80x 瓶颈①）：namespace 名字解析无锁读缓存。
    /// 点查热路径每 op 要过 namespace_names（RwLock 读锁）+ namespaces
    /// （RwLock 读锁）两次加锁 + String hash；本缓存把两次锁读合并为
    /// 一次 atomic load。权威仍是 namespace_names/namespaces——
    /// create_namespace / rename_namespace / open 恢复时 store 全量快照。
    pub(crate) ns_lookup_cache: arc_swap::ArcSwap<HashMap<String, Arc<NamespaceRuntime>>>,
    pub(crate) next_ns_id: AtomicU64,
    /// A62: ZoneMap 自适应阈值学习器
    ///
    /// 当前最佳 ZoneMap 扫描阈值（匹配率超过该值时用 ZoneMap 纯扫描）
    /// 范围 [0.05, 0.8]，初始 0.3（30% 匹配率触发切换）
    /// 用 AtomicU32 存储 f32 的位模式（AtomicF32 不是标准库类型）
    pub(crate) zone_map_threshold: std::sync::atomic::AtomicU32,
    /// A62: 策略切换统计（用于在线学习调整阈值）
    /// 记录两种策略的相对性能采样，平滑更新阈值
    pub(crate) zone_map_stats: std::sync::Mutex<ZoneMapStrategyStats>,
    /// D3：CAMAL 调优参数缓存（实例级，替代全局 GLOBAL_CAMAL_CACHE）。OnceLock 由
    /// executor 经 StorageBackend::set_camal_cache 注入；未注入时 get 返回 None（无调优）。
    pub(crate) camal_cache: std::sync::OnceLock<Arc<crate::camal_tuner::CamalParamsCache>>,
    /// 🔴-2: compact 互斥锁，防止并发 compact 破坏数据
    compact_lock: std::sync::Mutex<()>,
    /// F-1 修复（BATCH-46，2026-09-25）：compact↔前台写竞态屏障。
    ///
    /// 缺陷形态（复现锚点 tests/pax_direct_write_diff.rs + 引擎日志实证）：
    /// compact 的 recovery_scan → reset(swap_file) → re-insert 期间，前台
    /// insert 并发落盘——新行的索引条目进了 namespace index（点查可见），
    /// 但数据所在文件被 swap 原子替换清除（scan 不可见）= 行静默丢失。
    /// 恒定丢 3-5 行（GC 触发窗口内的写入），位置随触发时刻漂移。
    ///
    /// 修复：写路径（insert/insert_many/remove）持**读锁**（写写仍并发，
    /// 零性能回归）；compact 的 scan→reset→re-insert 关键段持**写锁**独占。
    pub(crate) write_barrier: std::sync::RwLock<()>,
}

impl PksEngine {
    /// 计算 namespace 应创建的 index 分区数
    ///
    /// 内存模式（write_shards > 0）：每个写入 region 拥有独立的 Index，
    /// 实现线程亲和性写入零锁竞争。
    /// 磁盘模式（write_shards == 0）：单分区，退化为普通 Index。
    #[inline]
    pub(crate) fn index_shard_count(&self) -> usize {
        let ws = self.regions.num_write_shards();
        if ws > 0 { ws } else { 1 }
    }

    #[inline]
    pub(crate) fn key_at_offset(&self, offset: u64, ns_id: u16) -> Option<Vec<u8>> {
        self.read_kv_at(offset, ns_id).ok().map(|(k, _)| k)
    }

    fn decode_kv_probe(
        slice: &[u8],
        header_size: usize,
        expected_ns: u16,
    ) -> Option<EitherReadResult> {
        if slice.len() < header_size || clear_encrypted_tag(slice[0]) != format::TAG_INSERT {
            return None;
        }
        if u16::from_le_bytes([slice[1], slice[2]]) != expected_ns {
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
        if slice.len() >= value_end {
            let key = slice[header_size..key_end].to_vec();
            let value = slice[key_end + 4..value_end].to_vec();
            Some(EitherReadResult::Done((key, value)))
        } else {
            Some(EitherReadResult::NeedRetry(value_end))
        }
    }

    fn read_kv_fallback(
        &self,
        payload_offset: u64,
        expected_ns: u16,
        header_size: usize,
    ) -> EngineResult<(Vec<u8>, Vec<u8>)> {
        let header = self.regions.read_at(payload_offset, header_size)?;
        if clear_encrypted_tag(header[0]) != format::TAG_INSERT {
            return Err(EngineError::KeyNotFound);
        }
        if u16::from_le_bytes([header[1], header[2]]) != expected_ns {
            return Err(EngineError::KeyNotFound);
        }
        let key_len = u16::from_le_bytes([header[3], header[4]]) as usize;
        let key = self
            .regions
            .read_at(payload_offset + header_size as u64, key_len)?;
        let value_len_offset = payload_offset + header_size as u64 + key_len as u64;
        let len_bytes = self.regions.read_at(value_len_offset, 4)?;
        if len_bytes.len() != 4 {
            return Err(EngineError::Corrupted {
                offset: value_len_offset,
                reason: "value length truncated".to_string(),
            });
        }
        let value_len =
            u32::from_le_bytes([len_bytes[0], len_bytes[1], len_bytes[2], len_bytes[3]]) as usize;
        let value = self.regions.read_at(value_len_offset + 4, value_len)?;
        Ok((key, value))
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

        // 短文件中 probe_read 可能超过 mmap 长度，必须回退到精确长度读取。
        let retry_info = match self
            .regions
            .read_zero_copy(payload_offset, probe_read, |slice| {
                Self::decode_kv_probe(slice, header_size, expected_ns)
            }) {
            Ok(result) => result,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                return self.read_kv_fallback(payload_offset, expected_ns, header_size);
            }
            Err(e) => return Err(EngineError::Io(e)),
        };

        // 第二阶段：如果需要重试，用真实长度重新读取
        match retry_info {
            Some(EitherReadResult::Done(kv)) => Ok(kv),
            Some(EitherReadResult::NeedRetry(needed_len)) => self
                .regions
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
                .ok_or(EngineError::KeyNotFound),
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

    /// B49：DROP 前强刷全 journal——scan 走 mmap 只见已 flush 数据，
    /// 未 flush 尾部对 scan 不可见（假阴性），会让 drop_table 复核补清
    /// 漏掉真实残留（幽灵行终因，BATCH-49）。全 region flush+fsync，
    /// 内存模式为空操作。
    pub fn flush_all_journals(&self) -> EngineResult<()> {
        self.regions.sync().map_err(EngineError::Io)
    }

    pub fn compact(&self) -> EngineResult<()> {
        // 🔴-2: 防止并发 compact 破坏数据
        let _compact_guard = self
            .compact_lock
            .lock()
            .map_err(|_| EngineError::Io(std::io::Error::other("compact lock poisoned")))?;
        // F-1 修复（BATCH-46）：写屏障独占——recovery_scan 之后到达的任何前台写
        // （insert/insert_many/remove）都会落进将被 swap 掉的旧文件，而其索引
        // 条目已入 namespace index = 点查可见、scan 不可见 = 行静默丢失
        // （复现：tests/pax_direct_write_diff.rs，恒丢 GC 窗口内新写行）。
        // 持写锁贯穿 scan→reset→re-insert 全程：并发写在屏障外排队，compact
        // 完成后落新文件，读写语义完整。compact 是低频后台动作，独占代价可接受。
        let _write_guard = self
            .write_barrier
            .write()
            .map_err(|_| EngineError::Io(std::io::Error::other("write barrier poisoned")))?;
        self.regions.sync()?;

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
                    format::Record::VLogInsert {
                        ns_id,
                        key,
                        vlog_segment,
                        vlog_offset,
                        vlog_value_len,
                        ..
                    } => {
                        let vref = crate::bitcask::vlog::VLogRef {
                            segment_id: vlog_segment,
                            offset: vlog_offset,
                            value_len: vlog_value_len,
                        };
                        if let Ok(vlog_value) = self.vlog.read(&vref) {
                            latest.insert((ns_id, key.to_vec()), vlog_value);
                        }
                    }
                    format::Record::Remove { ns_id, key } => {
                        latest.remove(&(ns_id, key.to_vec()));
                    }
                    _ => {}
                }
            }
        }

        // A-44 修复：空间回收 — 清空旧 region 数据 + 索引，再重新写入
        self.reset_storage_for_compact()?;

        for ((ns_id, key), value) in latest {
            // Plan52：rename 后 runtime.name 是旧名，按 namespace_names
            // 反查当前有效名再 re-insert（查不到说明 namespace 已被删，跳过）。
            let name = match self.namespace_current_name(ns_id) {
                Some(n) => n,
                None => continue,
            };
            // F-1（BATCH-46）：re-insert 走无屏障内核——当前线程已持 write_barrier
            // 写锁，走公共 insert（内部取读锁）会同线程 RwLock 重入死锁
            // （bitcask_compact_race 测试实证捕获）。
            if let Err(e) = self.insert_unlocked(&name, &key, &value) {
                tracing::warn!(ns_id, error = %e, "compact: re-insert failed, skipping key");
            }
        }

        // 🔴-18.31 修复：compact 结尾必须 sync 新写入的 region。
        // 原实现开头 sync 了旧数据，reset+re-insert 后无最终 sync——
        // crash 后刚 compact 的数据丢失。GC worker 后台调 compact。
        self.regions.sync()?;
        self.vlog.sync()?;

        tracing::info!("compact(A-44): space reclamation completed");
        Ok(())
    }

    /// A-44: compact 空间回收辅助 — 清空旧 region 数据 + 所有 namespace 索引。
    ///
    /// 磁盘模式：创建空临时文件，通过 swap_file 原子替换，物理回收旧 region 空间。
    ///           swap 后需重写 namespace 注册记录，否则 reopen 时 recover_runtime_state 找不到。
    /// 内存模式：仅清空索引（内存数据随进程消失，无需物理回收）。
    fn reset_storage_for_compact(&self) -> EngineResult<()> {
        use std::sync::atomic::Ordering;

        // 收集 namespace 信息（swap 后需重写到新 region）
        let ns_infos: Vec<(u16, String, Vec<String>)> = self
            .namespaces
            .read()
            .values()
            .map(|ns| (ns.id, ns.name.clone(), ns.indexed_fields.clone()))
            .collect();

        if !self.regions.memory {
            let tmp = tempfile::tempdir().map_err(EngineError::Io)?;
            let empty_path = tmp.path().join("compact_empty.journal");
            std::fs::write(&empty_path, b"")?;
            self.regions.swap_file(&empty_path)?;

            // 重写 namespace 注册记录到新 region（reopen 依赖）
            for (ns_id, name, fields) in &ns_infos {
                let payload = format::encode_namespace_payload(*ns_id, name.as_bytes(), fields)?;
                self.regions.append(&payload)?;
            }
        }

        // 清空所有 namespace 的索引：旧 record_ptr 全部失效
        for ns in self.namespaces.read().values() {
            ns.index.clear();
            ns.live_keys.clear();
            ns.record_count.store(0, Ordering::Release);
            *ns.field_indexes.write() =
                crate::bitcask::field_index::FieldIndexManager::new(&ns.indexed_fields);
            *ns.direct_index.write() = None;
        }

        Ok(())
    }
}
#[cfg(test)]
mod compact_more_tests;
#[cfg(test)]
mod engine_layer_tests;
