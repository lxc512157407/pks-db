use super::super::helpers::{
    pack_record_ptr, parse_value_to_json, parse_value_to_json_with_types, unpack_record_ptr,
};
/// RegionManager 追加/读取/同步操作
use super::core::RegionManager;
use crate::bitcask::format;
use crate::bitcask::journal::{Journal, SyncPolicy};
use crate::bitcask::vlog::ScanMode;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

impl RegionManager {
    pub fn append(&self, payload: &[u8]) -> std::io::Result<u64> {
        let region_id = self.active_region.load(Ordering::Acquire) as u16;
        let journal = self.get_region(region_id)?;
        let offset = journal.append(payload)?;
        let record_ptr = pack_record_ptr(region_id, offset.get());
        self.update_region_meta(region_id, payload, journal.file_size());
        self.rotate_if_needed(region_id, &journal)?;
        Ok(record_ptr)
    }

    pub fn append_batch(&self, payloads: &[&[u8]]) -> std::io::Result<Vec<u64>> {
        let region_id = self.active_region.load(Ordering::Acquire) as u16;
        self.append_batch_to_region(region_id, payloads)
    }

    /// 返回并发写入 shard 数（内存模式下 >0，磁盘模式下 0）
    #[inline]
    pub fn num_write_shards(&self) -> usize {
        self.write_shards
    }

    /// 向指定 region 写入批量数据（shared-nothing 并发写入的核心方法）
    ///
    /// 不同线程/不同 key hash 落入不同 region_id，
    /// 各 region 有独立 journal Mutex，互不阻塞。
    pub fn append_batch_to_region(
        &self,
        region_id: u16,
        payloads: &[&[u8]],
    ) -> std::io::Result<Vec<u64>> {
        let journal = self.get_region(region_id)?;
        let batch = journal.append_batch(payloads)?;
        // 批量更新 meta：一次锁替代 N 次，内存模式跳过 zone map（封存时重建）
        self.update_region_meta_batch(region_id, payloads.len(), journal.file_size());
        let offsets: Vec<u64> = batch
            .offsets
            .into_iter()
            .map(|offset| pack_record_ptr(region_id, offset.get()))
            .collect();
        self.rotate_if_needed(region_id, &journal)?;
        Ok(offsets)
    }

    pub fn read_at(&self, record_ptr: u64, len: usize) -> std::io::Result<Vec<u8>> {
        let (region_id, offset) = unpack_record_ptr(record_ptr);
        self.get_region(region_id)?.read_at(offset, len)
    }

    /// 零拷贝读取
    #[inline]
    pub fn read_zero_copy<F, R>(&self, record_ptr: u64, len: usize, f: F) -> std::io::Result<R>
    where
        F: FnOnce(&[u8]) -> R,
    {
        let (region_id, offset) = unpack_record_ptr(record_ptr);
        self.get_region(region_id)?.read_zero_copy(offset, len, f)
    }

    /// 单 region 批量零拷贝读（plan56 P1-③ MGET）：一次 journal 锁解出
    /// 该 region 内全部 offsets。失败项 None（不拖垮整批）。
    pub fn read_many_zero_copy_by_region<F, R>(
        &self,
        region_id: u16,
        reads: &[(u64, usize)],
        f: F,
    ) -> std::io::Result<Vec<Option<R>>>
    where
        F: Fn(usize, &[u8]) -> R,
    {
        let journal = self.get_region(region_id)?;
        journal.read_many_zero_copy(reads, f)
    }

    /// 预取 mmap 数据到 CPU cache
    #[inline]
    pub fn prefetch_at(&self, record_ptr: u64) {
        let (region_id, offset) = unpack_record_ptr(record_ptr);
        if let Some(journal) = self.regions.read().get(&region_id) {
            journal.prefetch_at(offset);
        }
    }

    pub fn recovery_scan(&self) -> std::io::Result<Vec<(Vec<u8>, u64)>> {
        let regions = self.regions.read();
        let mut ids: Vec<u16> = regions.keys().copied().collect();
        ids.sort_unstable();
        let mut records = Vec::new();
        for region_id in ids {
            if let Some(journal) = regions.get(&region_id) {
                for (payload, offset) in journal.recovery_scan()? {
                    records.push((payload, pack_record_ptr(region_id, offset.get())));
                }
            }
        }
        Ok(records)
    }

    /// 流式恢复扫描（P2 有界化，codeview 2026-09-29）：按 region id 升序逐帧
    /// 回调 `on_frame(region_id, payload, record_ptr)`，零积聚。
    /// 损坏语义与 [`Self::recovery_scan`] 一致（坏帧停该 region，继续下一个）。
    pub fn recovery_scan_streaming<F>(&self, mut on_frame: F) -> std::io::Result<()>
    where
        F: FnMut(u16, Vec<u8>, u64),
    {
        let regions = self.regions.read();
        let mut ids: Vec<u16> = regions.keys().copied().collect();
        ids.sort_unstable();
        for region_id in ids {
            if let Some(journal) = regions.get(&region_id) {
                journal.recovery_scan_streaming(|payload, offset| {
                    on_frame(region_id, payload, pack_record_ptr(region_id, offset));
                })?;
            }
        }
        Ok(())
    }

    /// 按 record_ptr 回读单条 payload（`payload_len` 由第一遍扫描时记录——
    /// 帧布局 header(8)+payload+crc(4) 使回读必须知道长度，无法从 offset
    /// 单独推导）。compact 第二遍逐条回读写临时 journal 用。
    pub fn read_payload_at(&self, record_ptr: u64, payload_len: usize) -> std::io::Result<Vec<u8>> {
        let (region_id, offset) = unpack_record_ptr(record_ptr);
        let regions = self.regions.read();
        let journal = regions
            .get(&region_id)
            .ok_or_else(|| std::io::Error::other("region not found during compact re-read"))?;
        journal.read_at(offset, payload_len)
    }

    pub fn sync(&self) -> std::io::Result<()> {
        for journal in self.regions.read().values() {
            journal.sync()?;
        }
        Ok(())
    }

    /// 对所有 region journal 设置 mmap 预取策略（eMMC 读优化）
    ///
    /// 在全表扫描前调用 `advise_all(FullScan)`，点查前调用 `advise_all(PointLookup)`。
    pub fn advise_all(&self, mode: ScanMode) -> std::io::Result<()> {
        for journal in self.regions.read().values() {
            journal.advise_access_pattern(mode)?;
        }
        Ok(())
    }

    pub fn metas(&self) -> Vec<super::super::types::RegionMeta> {
        let mut metas: Vec<super::super::types::RegionMeta> =
            self.metas.read().values().cloned().collect();
        metas.sort_by_key(|meta| meta.id);
        metas
    }

    /// 返回 bitcask 内部的 RegionMeta 列表（供 `region::RegionManager::from_bitcask_metas` 转换）。
    ///
    /// 这是下一代架构的 Breaking Change 入口：将 bitcask 内部的 RegionMeta
    /// 暴露给 `region/` 模块，使其能转换为后端无关的 `region::RegionMeta`。
    pub fn region_metas(&self) -> Vec<crate::bitcask::region::RegionMeta> {
        self.metas()
    }

    pub fn path(&self) -> &Path {
        &self.base_path
    }

    /// 返回 region 的同步策略（用于 compact 构建临时 journal 时保持同策略）。
    pub(crate) fn sync_policy(&self) -> SyncPolicy {
        self.sync_policy
    }

    pub fn region_id_of(record_ptr: u64) -> u16 {
        (record_ptr >> 48) as u16
    }

    pub fn swap_file(&self, replacement_path: &Path) -> std::io::Result<()> {
        let region0 = self.get_region(0)?;
        region0.swap_file(replacement_path)?;
        if !self.memory {
            self.cleanup_old_regions();
        }
        let file_size = region0.file_size();
        let mut metas = self.metas.write();
        metas.clear();
        metas.insert(
            0,
            super::super::types::RegionMeta::new(
                0,
                super::super::types::RegionState::Open,
                file_size,
            ),
        );
        self.active_region.store(0, Ordering::Release);
        Ok(())
    }

    pub fn get_journal(&self, region_id: u16) -> Option<Arc<Journal>> {
        self.regions.read().get(&region_id).cloned()
    }

    fn update_region_meta(&self, region_id: u16, payload: &[u8], file_size: u64) {
        let mut metas = self.metas.write();
        let meta = metas.entry(region_id).or_insert_with(|| {
            super::super::types::RegionMeta::new(
                region_id,
                super::super::types::RegionState::Open,
                file_size,
            )
        });
        meta.file_size = file_size;
        meta.record_count += 1;
        match format::decode_record(payload) {
            Ok(format::Record::Insert {
                ns_id, key, value, ..
            }) => {
                meta.key_zone.update(key);
                // 🟠-22：查 ns_schema 解码 V2/V3 格式
                let schema = self.ns_schemas.read().get(&ns_id).cloned();
                let parsed = if let Some(ref s) = schema {
                    parse_value_to_json_with_types(value, &s.field_names, &s.field_types)
                } else {
                    parse_value_to_json(value, None)
                };
                if let Some(row) = parsed
                    && let Some(obj) = row.as_object()
                {
                    for (field, val) in obj {
                        meta.update_field(ns_id, field, val);
                    }
                }
            }
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(
                    region_id,
                    error = %e,
                    "decode_record failed, Zone Map will be incomplete"
                );
            }
        }
    }

    /// 批量更新 region meta：一次写锁，无逐行 decode/JSON 反序列化
    ///
    /// 内存模式下仅更新 record_count（封存时重建 zone map / field stats），
    /// 避免 16 线程竞争全局 metas 写锁 + JSON 反序列化开销。
    /// 磁盘模式下一次锁更新 record_count + file_size。
    fn update_region_meta_batch(&self, region_id: u16, count: usize, file_size: u64) {
        let mut metas = self.metas.write();
        let meta = metas.entry(region_id).or_insert_with(|| {
            super::super::types::RegionMeta::new(
                region_id,
                super::super::types::RegionState::Open,
                file_size,
            )
        });
        // BATCH13-🔴-4: 内存模式也必须累加 record_count。
        // 原实现 `if self.memory { return; }` 导致批量插入的 record_count 永远为 0，
        // 而单条插入（append → update_region_meta）又会累加，同表混用两种写入方式时
        // meta.record_count 小于真实行数。Zone map / field stats 在内存模式下
        // 由封存逻辑重建，但 record_count 是运行时统计，必须实时更新。
        meta.file_size = file_size;
        meta.record_count += count as u64;
    }

    fn cleanup_old_regions(&self) {
        let mut regions = self.regions.write();
        let old_ids: Vec<u16> = regions.keys().copied().filter(|id| *id != 0).collect();
        for id in old_ids {
            regions.remove(&id);
            let path = super::super::helpers::region_path(&self.base_path, id);
            // P1 修复（codeview 2026-09-29）：删除失败静默吞错 = 已压缩数据
            // 复活向量——discover_region_ids 以目录枚举为权威，残留的
            // `.r{N}.journal` 在重启后被重新发现、按 id 升序重放，陈旧 Insert
            // 以"最后写入"身份覆盖压缩后状态（墓碑清除过的行复活且指向旧
            // offset）。改为：删除失败 → 墓碑改名（`.obsolete` 后缀退出
            // discover 的 `.journal` 匹配集，重启不复活）；改名也失败
            // （Windows 句柄未释放）→ error 留痕供运维介入，绝不静默。
            if let Err(e) = std::fs::remove_file(&path) {
                let file_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("region");
                let tombstone = path.with_file_name(format!("{file_name}.obsolete"));
                match std::fs::rename(&path, &tombstone) {
                    Ok(()) => tracing::warn!(
                        path = %path.display(),
                        tombstone = %tombstone.display(),
                        error = %e,
                        "region file deletion failed; tombstone-renamed out of discovery set (no stale data revival on restart)"
                    ),
                    Err(e2) => tracing::error!(
                        path = %path.display(),
                        error = %e,
                        rename_error = %e2,
                        "region file deletion and tombstone rename both failed; file will be rediscovered and replayed on restart (data revival risk), manual cleanup required"
                    ),
                }
            }
        }
    }
}
