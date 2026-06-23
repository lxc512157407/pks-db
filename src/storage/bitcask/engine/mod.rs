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
use std::fs;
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
mod direct_scan_helpers;
mod direct_scan_raw;
mod error;
mod field_query;
mod get;
mod insert;
mod mod_helpers;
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

impl PksEngine {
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

    fn rebuild_runtime_indexes(
        &self,
        rebuilt: HashMap<(u16, Vec<u8>), (Vec<u8>, u64)>,
    ) -> EngineResult<()> {
        for ns in self.namespaces.read().values() {
            if let Some(di) = ns.direct_index.read().as_ref() {
                for key in ns.live_keys.read().iter().filter(|key| key.len() == 8) {
                    let direct_key =
                        i64::from_le_bytes(key.as_slice().try_into().map_err(|_| {
                            EngineError::InvalidConfig(
                                "direct index key length mismatch".to_string(),
                            )
                        })?);
                    di.mark_removed(direct_key);
                }
            }
            ns.index.clear();
            ns.live_keys.write().clear();
            ns.field_indexes.write().clear();
            ns.record_count
                .store(0, std::sync::atomic::Ordering::Release);
        }

        for ((ns_id, key), (value, offset)) in rebuilt {
            let Some(ns) = self.namespaces.read().get(&ns_id).cloned() else {
                continue;
            };
            ns.index.replace(&key, offset, |_| None);
            if key.len() == 8 {
                if let Some(di) = ns.direct_index.read().as_ref() {
                    let direct_key =
                        i64::from_le_bytes(key.as_slice().try_into().map_err(|_| {
                            EngineError::InvalidConfig(
                                "direct index key length mismatch".to_string(),
                            )
                        })?);
                    di.set(direct_key, offset);
                }
            }
            ns.live_keys.write().insert(key);
            ns.field_indexes.write().insert_record(&value, offset);
            ns.record_count
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
        Ok(())
    }

    /// 返回命名空间当前存活记录数。
    ///
    /// 直接读取 NamespaceRuntime 的 `record_count` 原子计数器，
    /// 该值在 insert/remove/compact 路径中以 AcqRel 语义维护。
    ///
    /// - `ns_name`：命名空间名称
    ///
    /// # 返回
    ///
    /// 成功返回记录数；命名空间不存在时返回 `NamespaceNotFound`。
    pub fn count(&self, ns_name: &str) -> EngineResult<u64> {
        let ns = self.get_ns_runtime(ns_name)?;
        Ok(ns.record_count.load(std::sync::atomic::Ordering::Acquire))
    }

    /// [`count`](Self::count) 的语义别名，返回命名空间存活记录数。
    ///
    /// 保留独立 API 以便上层在语义上区分"统计接口"与"存储引擎接口"。
    ///
    /// - `ns_name`：命名空间名称
    ///
    /// # 返回
    ///
    /// 成功返回记录数；命名空间不存在时返回 `NamespaceNotFound`。
    pub fn record_count(&self, ns_name: &str) -> EngineResult<u64> {
        self.count(ns_name)
    }

    /// 将 Region 与 VLog 的脏页强制刷盘。
    ///
    /// 刷盘前先同步 CAMAL writer 参数（A35），随后对 Region 与 VLog
    /// 分别调用 `sync`。适用于需要确保持久化截断点（如事务提交、
    /// 优雅关闭）的场景。
    ///
    /// # 错误
    ///
    /// Region 或 VLog 的 fsync 失败时透传底层 IO 错误。
    pub fn flush(&self) -> EngineResult<()> {
        // A35: flush before sync CAMAL batch/flush params
        self.sync_camal_writer_params();

        self.regions.sync()?;
        self.vlog.sync()?;
        Ok(())
    }

    /// 对 Region 日志进行物理压缩，消除已删除/覆盖的旧版本数据。
    ///
    /// 压缩流程：
    /// 1. 对 Region 做 recovery_scan，重放所有记录得到每个 (ns_id, key) 的最新值
    /// 2. 将最新版本写入临时 `.compact.tmp` journal 并 fsync
    /// 3. 用临时文件原子替换原 Region 文件
    /// 4. 调用 `rebuild_runtime_indexes` 重建内存索引（主键/字段/DirectIndex/live_keys）
    ///
    /// # 错误
    ///
    /// recovery_scan、临时 journal 写入、文件替换或索引重建任一失败即返回错误；
    /// 失败时原 Region 文件不会被替换。
    ///
    /// # 注意
    ///
    /// 压缩期间会持有 namespaces 读锁进行扫描，期间写入会被阻塞。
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

        let compact_path = self.regions.path().with_extension("compact.tmp");
        if compact_path.exists() {
            fs::remove_file(&compact_path)?;
        }
        let compact_journal = crate::storage::bitcask::journal::Journal::open(
            &compact_path,
            crate::storage::bitcask::journal::SyncPolicy::WriteThrough,
        )?;

        let mut rebuilt = HashMap::with_capacity(latest.len());
        for ((ns_id, key), value) in &latest {
            let payload = format::encode_insert_payload(*ns_id, key, value, 0, false)?;
            let offset = compact_journal.append(&payload)?;
            rebuilt.insert((*ns_id, key.clone()), (value.clone(), offset));
        }
        compact_journal.sync()?;
        drop(compact_journal);

        self.regions.swap_file(&compact_path)?;
        self.rebuild_runtime_indexes(rebuilt)?;

        Ok(())
    }
}
