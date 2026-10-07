//! 批量写入（自 insert.rs 1:1 下沉）：insert_many / insert_many_raw。

use super::super::error::{EngineError, EngineResult};
use super::super::namespace::NamespaceRuntime;
use crate::bitcask::format;
use crate::bitcask::index::{ReplaceResult, thread_shard_index};
use std::sync::atomic::Ordering;

use super::super::PksEngine;

impl super::super::PksEngine {
    /// 已存在的 key 会被覆盖，旧 offset 对应的字段索引记录先 remove 再 insert。
    pub fn insert_many(
        &self,
        ns_name: &str,
        pairs: &[(Vec<u8>, Vec<u8>)],
    ) -> EngineResult<Vec<u64>> {
        if std::env::var("B48_PROBE").is_ok() {
            for (k, v) in pairs {
                if v.windows(2).any(|w| w == b"GH") {
                    let pv = String::from_utf8_lossy(&v[..v.len().min(200)]).to_string();
                    let hexl: Vec<String> = v[..v.len().min(120)].iter().map(|b| format!("{b:02x}")).collect();
                    eprintln!("B49-GHWRITE ns={ns_name} key={:?} op=insert_many val={pv} hex={}", k, hexl.join(""));
                    if std::env::var("B48_BT").is_ok() {
                        let bt = std::backtrace::Backtrace::force_capture();
                        eprintln!("BT-many
{:?}", bt);
                        break;
                    }
                }
            }
        }
        if pairs.is_empty() {
            return Ok(Vec::new());
        }

        // F-1（BATCH-46）：读屏障——与 compact 写锁互斥（同 insert 注释）
        let _wb = self
            .write_barrier
            .read()
            .map_err(|_| super::super::error::EngineError::Io(std::io::Error::other("write barrier poisoned")))?;
        let ns = self.get_ns_runtime(ns_name)?;
        let ns_id = ns.id;

        let mut encoded_payloads: Vec<Vec<u8>> = Vec::with_capacity(pairs.len());
        for (key, value) in pairs {
            // B69: 调用公共编码方法
            let payload = self.encode_single_payload(ns_id, key, value)?;
            encoded_payloads.push(payload);
        }

        // === 线程亲和性 region 写入（shared-nothing：每个线程固定写一个 region）===
        let num_shards = self.regions.num_write_shards();
        let all_offsets: Vec<u64> = {
            let payload_refs: Vec<&[u8]> = encoded_payloads.iter().map(|p| p.as_slice()).collect();
            if num_shards > 0 {
                let shard = thread_shard_index(num_shards);
                self.regions
                    .append_batch_to_region(shard as u16, &payload_refs)?
            } else {
                self.regions.append_batch(&payload_refs)?
            }
        };

        let index_items: Vec<(&[u8], u64)> = pairs
            .iter()
            .enumerate()
            .map(|(i, (key, _))| (key.as_slice(), all_offsets[i]))
            .collect();

        // H83: SAFETY — 同上，engine_ptr 在闭包同步执行期间始终有效
        let engine_ptr = self as *const Self;
        let results = ns
            .index
            .replace_batch(&index_items, move |old_offset| unsafe {
                (*engine_ptr).key_at_offset(old_offset, ns_id)
            });

        let mut new_key_indices: Vec<usize> = Vec::new();
        let mut replace_indices: Vec<(u64, usize)> = Vec::new(); // (old_offset, pair_idx)
        let mut need_grow_count: usize = 0; // CR-2026-09-06-C2：泄露 key 计数（替代静默吞）

        for (i, result) in results {
            match result {
                ReplaceResult::Inserted => {
                    new_key_indices.push(i);
                }
                ReplaceResult::Replaced(old_offset) => {
                    replace_indices.push((old_offset, i));
                }
                // CR-2026-09-06-C2：不再静默吞 NeedGrow。底层 process_shard_batch
                // 有 grow 循环兜底（hash_index_batch.rs:103-126），返回 NeedGrow 说明
                // 扩容后仍失败——该 key 的索引未写入，数据进 journal 但永远查不到。
                // 上报错误让调用方感知并处理（重试或告警），而不是伪装成功。
                ReplaceResult::NeedGrow => {
                    need_grow_count += 1;
                }
            }
        }

        if need_grow_count > 0 {
            return Err(EngineError::Corrupted {
                offset: 0,
                reason: format!(
                    "insert_many: {} key(s) failed index update (hash table grow-retry exhausted); \
                     those keys are in journal but not indexed — data leak. Retry with smaller batch",
                    need_grow_count
                ),
            });
        }

        if !new_key_indices.is_empty() {
            let keys_to_insert: Vec<Vec<u8>> = new_key_indices
                .iter()
                .map(|&i| pairs[i].0.clone())
                .collect();
            ns.live_keys.insert_batch(keys_to_insert);
            ns.record_count
                .fetch_add(new_key_indices.len() as u64, Ordering::AcqRel);
        }

        // 批量导入优化：大批量（>2048）跳过 field_index 维护，标记 dirty
        // 小批量正常更新，保证单条/少量插入的索引实时性
        const FIDX_BULK_THRESHOLD: usize = 2048;
        if pairs.len() <= FIDX_BULK_THRESHOLD {
            let mut fidx = ns.field_indexes.write();
            for (old_offset, pair_idx) in &replace_indices {
                fidx.remove_by_ptr(*old_offset);
                fidx.insert_record(&pairs[*pair_idx].1, all_offsets[*pair_idx]);
            }
            for &pair_idx in &new_key_indices {
                fidx.insert_record(&pairs[pair_idx].1, all_offsets[pair_idx]);
            }
        } else {
            ns.field_indexes_dirty.store(true, Ordering::Release);
        }

        // 刷新 DirectIndex：检测连续 i64 key → set_batch，否则逐行
        Self::refresh_direct_index_batch(&ns, pairs, &all_offsets);

        Ok(all_offsets)
    }

    /// 批量插入多条 key-value 记录（轻量版，不维护字段倒排索引）。
    ///
    /// 与 [`insert_many`](Self::insert_many) 的差异：
    /// - 不检查 VLog 分离，所有 value 行内存储
    /// - 不维护字段倒排索引（live_keys 现已同步维护——见下方 insert_batch，
    ///   OrphanResurrection 实测发现本注释曾与实现脱节）
    /// - 仅更新主键哈希索引、live_keys 与 record_count
    ///
    /// 适合导入阶段或后续通过 [`build_secondary_indexes`](Self::build_secondary_indexes)
    /// 统一重建索引的场景。
    ///
    /// - `ns_name`：目标命名空间
    /// - `pairs`：待插入的 `(key, value)` 切片
    ///
    /// # 返回
    ///
    /// 成功返回**新增**（非覆盖）的记录数；输入为空时返回 0；
    /// 命名空间不存在或底层写入失败时返回错误。
    pub fn insert_many_raw(
        &self,
        ns_name: &str,
        pairs: &[(Vec<u8>, Vec<u8>)],
    ) -> EngineResult<u64> {
        if pairs.is_empty() {
            return Ok(0);
        }

        let ns = self.get_ns_runtime(ns_name)?;
        let ns_id = ns.id;

        let mut encoded_payloads: Vec<Vec<u8>> = Vec::with_capacity(pairs.len());
        for (key, value) in pairs {
            encoded_payloads.push(format::encode_insert_payload(ns_id, key, value, 0, false)?);
        }

        // === 线程亲和性 region 写入 ===
        let num_shards = self.regions.num_write_shards();
        let all_offsets: Vec<u64> = {
            let payload_refs: Vec<&[u8]> = encoded_payloads.iter().map(|p| p.as_slice()).collect();
            if num_shards > 0 {
                let shard = thread_shard_index(num_shards);
                self.regions
                    .append_batch_to_region(shard as u16, &payload_refs)?
            } else {
                self.regions.append_batch(&payload_refs)?
            }
        };

        // 批量更新索引（64 分片内部并发，无全局锁）
        let index_items: Vec<(&[u8], u64)> = pairs
            .iter()
            .enumerate()
            .map(|(i, (key, _))| (key.as_slice(), all_offsets[i]))
            .collect();
        // SAFETY: `engine_ptr` 由 `self as *const Self` 得到，self 由 Arc<PksEngine> 持有，
        // 闭包 `key_at_offset` 在当前线程同步执行（replace_batch 同步调用），期间 self 不会释放。
        let engine_ptr = self as *const Self;
        let results = ns
            .index
            .replace_batch(&index_items, move |old_offset| unsafe {
                (*engine_ptr).key_at_offset(old_offset, ns_id)
            });

        // 收集新增 key，批量插入分片化 live_keys（64 分片，无全局锁）
        let mut new_keys: Vec<Vec<u8>> = Vec::new();
        let mut count: u64 = 0;
        let mut raw_need_grow_count: usize = 0; // CR-2026-09-06-C2：同 insert_many，不静默吞
        for (i, result) in results {
            match result {
                ReplaceResult::Inserted => {
                    new_keys.push(pairs[i].0.clone());
                    count += 1;
                }
                ReplaceResult::Replaced(_) => {}
                ReplaceResult::NeedGrow => {
                    raw_need_grow_count += 1;
                }
            }
        }

        // CR-2026-09-06-C2：NeedGrow 经 grow-retry 兜底后仍出现 = 索引未写入，
        // 返回错误而非静默丢索引（insert_many_raw 常用于批量导入，静默丢索引
        // 意味着导入"成功"但部分 key 永远查不到）。
        if raw_need_grow_count > 0 {
            return Err(EngineError::Corrupted {
                offset: 0,
                reason: format!(
                    "insert_many_raw: {} key(s) failed index update (hash table grow-retry exhausted); \
                     those keys are in journal but not indexed. Retry with smaller batch",
                    raw_need_grow_count
                ),
            });
        }

        if !new_keys.is_empty() {
            let key_count = new_keys.len();
            ns.live_keys.insert_batch(new_keys);
            ns.record_count
                .fetch_add(key_count as u64, Ordering::AcqRel);
        }

        // 刷新 DirectIndex
        for (i, offset) in all_offsets.iter().enumerate() {
            Self::refresh_direct_index(&ns, &pairs[i].0, *offset);
        }

        Ok(count)
    }

    /// 扫描命名空间所有现存记录，重建字段倒排索引与 live_keys 集合。
    ///
    /// 遍历 `index` 中的每个 entry，读取其对应的 (key, value)，将 value
    /// 重新插入 `field_indexes`，并将 key 加入 `live_keys`。
    /// 适用于通过 [`insert_many_raw`](Self::insert_many_raw) 批量导入后
    /// 补建二级索引，或索引损坏后的修复场景。
    ///
    /// - `ns_name`：目标命名空间
    ///
    /// # 返回
    ///
    /// 成功返回重建的记录条数；命名空间不存在或读取失败时返回错误。
    pub fn build_secondary_indexes(&self, ns_name: &str) -> EngineResult<u64> {
        let ns = self.get_ns_runtime(ns_name)?;
        let ns_id = ns.id;
        let mut count: u64 = 0;

        let mut fidx = ns.field_indexes.write();

        ns.index.for_each_entry(|_key, offset| {
            if let Ok((key, value)) = self.read_kv_at(offset, ns_id) {
                fidx.insert_record(&value, offset);
                ns.live_keys.insert(key);
                count += 1;
            }
        });

        Ok(count)
    }
}
