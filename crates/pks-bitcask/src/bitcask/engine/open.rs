use super::PksEngine;
use super::ZoneMapStrategyStats;
use super::error::EngineResult;
use super::namespace::NamespaceRuntime;
use crate::bitcask::format;
use crate::bitcask::journal::SyncPolicy;
use crate::bitcask::region::RegionManager;
use crate::bitcask::vlog::VLogManager;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

impl PksEngine {
    pub fn open(path: &Path) -> EngineResult<Self> {
        Self::open_with_policy(path, SyncPolicy::OnFlush)
    }

    pub fn open_with_policy(path: &Path, sync_policy: SyncPolicy) -> EngineResult<Self> {
        let regions = RegionManager::open(path, sync_policy)?;
        let vlog = VLogManager::open(path)?;
        let namespaces = Arc::new(RwLock::new(HashMap::new()));
        let engine = Self {
            regions,
            vlog,
            namespaces,
            namespace_names: RwLock::new(HashMap::new()),
            ns_lookup_cache: arc_swap::ArcSwap::from_pointee(HashMap::new()),
            next_ns_id: AtomicU64::new(1),
            point_advise_done: std::sync::atomic::AtomicBool::new(false),
            // A62: ZoneMap 自适应阈值初始化（0.3f32 的位模式）
            zone_map_threshold: std::sync::atomic::AtomicU32::new(0.3f32.to_bits()),
            zone_map_stats: std::sync::Mutex::new(ZoneMapStrategyStats::default()),
            camal_cache: std::sync::OnceLock::new(),
            // 🔴-2: compact 互斥锁初始化
            compact_lock: std::sync::Mutex::new(()),
            // F-1（BATCH-46）：compact↔前台写竞态屏障
            write_barrier: std::sync::RwLock::new(()),
        };
        engine.recover_runtime_state()?;
        engine.refresh_ns_lookup_cache();
        Ok(engine)
    }

    /// 从持久化 journal 恢复 namespace、hash index、live_keys、record_count 和字段索引。
    /// pub(crate)：compact 原子换入后需复用同一恢复路径重建内存索引。
    pub(crate) fn recover_runtime_state(&self) -> EngineResult<()> {
        let num_shards = self.index_shard_count();
        let records = self.regions.recovery_scan()?;
        for (payload, _) in &records {
            if let format::Record::Namespace {
                ns_id,
                name,
                indexed_fields,
            } = format::decode_record(payload)?
            {
                let rt = Arc::new(NamespaceRuntime::new_with_indexed_fields(
                    ns_id,
                    String::from_utf8_lossy(name).to_string(),
                    &indexed_fields,
                    num_shards,
                ));
                self.namespaces.write().insert(ns_id, Arc::clone(&rt));
                // Plan52：同 ns_id 后续 frame（rename 追加）到达时，先清掉
                // 旧 frame 建立的旧名映射，保证 reopen 后只有新名有效。
                let mut names = self.namespace_names.write();
                names.retain(|_, &mut id| id != ns_id);
                names.insert(rt.name.clone(), ns_id);
                self.next_ns_id
                    .fetch_max(ns_id as u64 + 1, Ordering::AcqRel);
            }
        }

        for (payload, offset) in records {
            match format::decode_record(&payload)? {
                format::Record::Insert {
                    ns_id, key, value, ..
                } => {
                    self.apply_insert_recovery(ns_id, key, value, offset);
                }
                format::Record::VLogInsert {
                    ns_id,
                    key,
                    vlog_segment,
                    vlog_offset,
                    vlog_value_len,
                    ..
                } => {
                    self.apply_vlog_insert_recovery(
                        ns_id,
                        key,
                        offset,
                        vlog_segment,
                        vlog_offset,
                        vlog_value_len,
                    );
                }
                format::Record::Remove { ns_id, key } => {
                    self.apply_remove_recovery(ns_id, key);
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// 恢复 Insert 记录：重建索引、live_keys、record_count、字段索引。
    fn apply_insert_recovery(&self, ns_id: u16, key: &[u8], value: &[u8], offset: u64) {
        if let Some(ns) = self.apply_index_recovery(ns_id, key, offset) {
            ns.field_indexes.write().insert_record(value, offset);
        }
    }

    /// 恢复 VLogInsert 记录：索引同 Insert，值从 vlog 读取后再建字段索引。
    fn apply_vlog_insert_recovery(
        &self,
        ns_id: u16,
        key: &[u8],
        offset: u64,
        vlog_segment: u16,
        vlog_offset: u32,
        vlog_value_len: u32,
    ) {
        if let Some(ns) = self.apply_index_recovery(ns_id, key, offset) {
            let vref = crate::bitcask::vlog::VLogRef {
                segment_id: vlog_segment,
                offset: vlog_offset,
                value_len: vlog_value_len,
            };
            match self.vlog.read(&vref) {
                Ok(vlog_value) => {
                    ns.field_indexes.write().insert_record(&vlog_value, offset);
                }
                // STORAGE-002 修复：VLog 读取失败（磁盘损坏/文件截断）不再静默吞没，
                // 记录 error 日志。数据本身已写入 Region 日志（offset 有效），
                // 主键哈希索引仍由 apply_index_recovery 重建，仅字段倒排索引缺失该记录。
                Err(e) => {
                    tracing::error!(
                        key = ?key,
                        offset,
                        segment_id = vlog_segment,
                        vlog_offset,
                        "VLog read failed; the field inverted index will lack this record (primary-key index unaffected): {}",
                        e
                    );
                }
            }
        }
    }

    /// 恢复路径公共前置：定位 namespace + 重建 hash 索引、live_keys、record_count。
    /// 返回 ns 引用供调用方继续填充 field_indexes。
    fn apply_index_recovery(
        &self,
        ns_id: u16,
        key: &[u8],
        offset: u64,
    ) -> Option<Arc<NamespaceRuntime>> {
        use crate::bitcask::index::ReplaceResult;
        let ns = self.namespaces.read().get(&ns_id).cloned()?;
        let result = ns.index.replace(key, offset, |_| None);
        ns.live_keys.insert(key.to_vec());
        if matches!(result, ReplaceResult::Inserted) {
            ns.record_count.fetch_add(1, Ordering::AcqRel);
        }
        Some(ns)
    }

    /// 恢复 Remove 记录：从索引/live_keys 移除并递减计数。
    fn apply_remove_recovery(&self, ns_id: u16, key: &[u8]) {
        let Some(ns) = self.namespaces.read().get(&ns_id).cloned() else {
            return;
        };
        let remove_result = ns.index.remove(key, |_| true);
        if let Some(old_offset) = remove_result {
            ns.field_indexes.write().remove_by_ptr(old_offset);
            ns.live_keys.remove(key);
            ns.record_count.fetch_sub(1, Ordering::AcqRel);
        }
    }

    pub fn open_memory() -> EngineResult<Self> {
        let regions = RegionManager::open_memory()?;
        let vlog = VLogManager::open_memory()?;
        let namespaces = Arc::new(RwLock::new(HashMap::new()));
        Ok(Self {
            regions,
            vlog,
            namespaces,
            namespace_names: RwLock::new(HashMap::new()),
            ns_lookup_cache: arc_swap::ArcSwap::from_pointee(HashMap::new()),
            next_ns_id: AtomicU64::new(1),
            point_advise_done: std::sync::atomic::AtomicBool::new(false),
            // A62: ZoneMap 自适应阈值初始化（0.3f32 的位模式）
            zone_map_threshold: std::sync::atomic::AtomicU32::new(0.3f32.to_bits()),
            zone_map_stats: std::sync::Mutex::new(ZoneMapStrategyStats::default()),
            camal_cache: std::sync::OnceLock::new(),
            // 🔴-2: compact 互斥锁初始化
            compact_lock: std::sync::Mutex::new(()),
            // F-1（BATCH-46）：compact↔前台写竞态屏障
            write_barrier: std::sync::RwLock::new(()),
        })
    }

    /// ephemeral 模式（Plan 42：全链纯内存，打开 µs 级）
    ///
    /// region journal + vlog 均为 WriteBackend::Mem——无临时文件、无 mmap、
    /// 无杀软扫描面、Drop 零清理。适用于测试 fixture、临时计算、缓存场景。
    /// 语义：关闭即丢，无崩溃恢复。
    pub fn open_ephemeral() -> EngineResult<Self> {
        let regions = RegionManager::open_ephemeral()?;
        let vlog = VLogManager::open_ephemeral()?;
        let namespaces = Arc::new(RwLock::new(HashMap::new()));
        Ok(Self {
            regions,
            vlog,
            namespaces,
            namespace_names: RwLock::new(HashMap::new()),
            ns_lookup_cache: arc_swap::ArcSwap::from_pointee(HashMap::new()),
            next_ns_id: AtomicU64::new(1),
            point_advise_done: std::sync::atomic::AtomicBool::new(false),
            zone_map_threshold: std::sync::atomic::AtomicU32::new(0.3f32.to_bits()),
            zone_map_stats: std::sync::Mutex::new(ZoneMapStrategyStats::default()),
            camal_cache: std::sync::OnceLock::new(),
            compact_lock: std::sync::Mutex::new(()),
            write_barrier: std::sync::RwLock::new(()),
        })
    }
}

// ═══════════════════════════════════════════════════════════════════════
// R4 全量批（plan41-coverage-closure，2026-09-17）：open(path) 持久化-重启
// 恢复闭环——namespace/数据/计数恢复、Remove tombstone 不复活、覆盖写取
// 最新值、open_memory 实例隔离。
// ═══════════════════════════════════════════════════════════════════════
#[cfg(test)]
mod engine_open_recovery_tests {
    use super::*;

    /// 引擎基「文件」路径（PksEngine::open 是文件基语义：region 0 = 该文件，
    /// 传目录本身 = Journal::open 打开目录 → Access Denied，open_path 注释实锤）
    ///
    /// P1-S5（codeview 2026-09-27）：**路径必须同 tag 稳定**——原实现把
    /// `SystemTime::now().as_nanos()` 拼进文件名，每次调用返回**不同**路径，
    /// 于是「写库 → drop → reopen」三步实际打开了两个互不相干的文件，
    /// reopen 恒等于空库 → 全表 NamespaceNotFound。该缺陷被 `#[ignore]`
    /// 标为「产品缺陷最小重现」，实为 **fixture 自身缺陷**（已用
    /// `recovery_scan` 逐帧诊断确认：Namespace/Insert frame 均正确持久化
    /// 与回放，引擎 reopen 语义无误）。路径唯一性由 tag + pid 保证。
    fn tmp_base(tag: &str) -> std::path::PathBuf {
        let p = tmp_base_path(tag);
        // 上一轮失败可能留下残留文件：reopen 语义测试必须先从干净状态起。
        let _ = std::fs::remove_file(&p);
        p
    }

    /// 同 tag 的稳定路径（不清残留——供 reopen 测试持有同一路径反复使用）。
    fn tmp_base_path(tag: &str) -> std::path::PathBuf {
        let mut p = std::env::temp_dir();
        p.push(format!("pks_r4_open_{tag}_{}", std::process::id()));
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        p
    }
    fn key(k: i64) -> Vec<u8> {
        k.to_le_bytes().to_vec()
    }

    #[test]
    fn open_empty_dir_gives_empty_engine() {
        let tag = "empty";
        let e = PksEngine::open(&tmp_base(tag)).unwrap();
        assert!(e.iter("nothing").is_err(), "无 namespace");
        let _ = std::fs::remove_file(tmp_base(tag));
    }

    /// P1-S5：reopen 恢复闭环（namespace / 数据 / 计数）。
    ///
    /// 2026-09-27 解除 ignore：原「产品缺陷」实为 fixture 每次生成新路径
    /// （见 `tmp_base` 注释），修正后引擎 reopen 语义经本测试验证正确。
    #[test]
    fn reopen_recovers_namespace_data_and_count() {
        let base = tmp_base("recover");
        {
            let e = PksEngine::open(&base).unwrap();
            e.create_namespace("rec").unwrap();
            let pairs: Vec<(Vec<u8>, Vec<u8>)> = (1..=5)
                .map(|i| (key(i), format!("v{i}").into_bytes()))
                .collect();
            e.insert_many("rec", &pairs).unwrap();
            e.flush().unwrap();
        } // drop：engine 关闭
        let e2 = PksEngine::open(&base).unwrap();
        assert_eq!(e2.record_count("rec").unwrap(), 5, "record_count 恢复");
        assert_eq!(
            e2.get("rec", &key(3)).unwrap(),
            Some(b"v3".to_vec()),
            "数据恢复"
        );
        assert_eq!(e2.iter("rec").unwrap().len(), 5, "iter 全量恢复");
        drop(e2);
        let _ = std::fs::remove_file(&base);
    }

    /// P1-S5：Remove tombstone 重放——删除不得复活。
    #[test]
    fn reopen_keeps_remove_tombstone_no_resurrection() {
        let base = tmp_base("tomb");
        {
            let e = PksEngine::open(&base).unwrap();
            e.create_namespace("tb").unwrap();
            e.insert("tb", &key(1), b"v1").unwrap();
            e.insert("tb", &key(2), b"v2").unwrap();
            e.flush().unwrap();
            e.remove("tb", &key(1)).unwrap();
            e.flush().unwrap();
        }
        let e2 = PksEngine::open(&base).unwrap();
        assert!(
            e2.get("tb", &key(1)).unwrap().is_none(),
            "Remove 重放：删除不复活"
        );
        assert_eq!(e2.record_count("tb").unwrap(), 1, "只剩 key=2");
        drop(e2);
        let _ = std::fs::remove_file(&base);
    }

    /// P1-S5：覆盖写重放取最新值（同 key 重复 Insert 不得重复计数）。
    #[test]
    fn reopen_overwritten_key_takes_latest() {
        let base = tmp_base("owr");
        {
            let e = PksEngine::open(&base).unwrap();
            e.create_namespace("ow").unwrap();
            e.insert("ow", &key(1), b"old").unwrap();
            e.insert("ow", &key(1), b"new").unwrap();
            e.flush().unwrap();
        }
        let e2 = PksEngine::open(&base).unwrap();
        assert_eq!(
            e2.get("ow", &key(1)).unwrap(),
            Some(b"new".to_vec()),
            "覆盖恢复取最新"
        );
        assert_eq!(e2.record_count("ow").unwrap(), 1, "重放去重：count=1");
        drop(e2);
        let _ = std::fs::remove_file(&base);
    }

    #[test]
    fn open_memory_instances_isolated() {
        let a = PksEngine::open_memory().unwrap();
        let b = PksEngine::open_memory().unwrap();
        a.create_namespace("ns").unwrap();
        a.insert("ns", &key(1), b"a").unwrap();
        assert!(
            b.get("ns", &key(1)).is_err(),
            "b 无该 namespace（实例隔离）"
        );
    }
}
