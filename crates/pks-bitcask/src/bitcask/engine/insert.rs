use super::error::{EngineError, EngineResult};
use super::namespace::NamespaceRuntime;
use crate::bitcask::format;
use crate::bitcask::index::{ReplaceResult, thread_shard_index};
use std::sync::atomic::Ordering;

// === 线程亲和性 region 分配器（shared-nothing 核心组件）===
// thread_shard_index 已迁移至 index 模块（partitioned.rs），
// 与 PartitionedIndex 共享同一个 thread_local，确保同一线程的
// journal 写入和 index 写入落在同一个分区。

/// 将 8 字节小端 key 解释为 i64（调用方保证 `key.len() == 8`，不足补 0）。
fn key_i64_le(key: &[u8]) -> i64 {
    i64::from_le_bytes(key[..].try_into().unwrap_or([0u8; 8]))
}

impl super::PksEngine {
    /// 当 key 为 8 字节 i64 且 namespace 已启用 DirectIndex 时，同步刷新 offset
    ///
    /// # 为什么需要这个函数
    ///
    /// `ensure_namespace` 会对 I64 主键表自动启用 DirectIndex。此后 `get()` 优先
    /// 查 DirectIndex。若 update 路径（update_binary / update_atomic / update）
    /// 仅调用 `engine.insert()` 而不刷新 DirectIndex，则 `get()` 始终返回旧 offset
    /// 指向的过期数据，导致：
    /// 1. 更新后读到的仍是旧值
    /// 2. 空更新比较（old_bytes == new_bytes）永远失败 → 无限写入 → 幂等性失效
    ///
    /// 将 DirectIndex 刷新统一放在 engine.insert() 层，所有调用者（insert /
    /// update_binary / update_atomic）自动受益，无需各自手动维护。
    fn refresh_direct_index(ns: &NamespaceRuntime, key: &[u8], offset: u64) {
        if key.len() == 8 {
            let di_guard = ns.direct_index.read();
            if let Some(ref di) = *di_guard {
                // SAFETY: key.len() == 8 已检查，copy_from_slice 不会 panic
                let mut arr = [0u8; 8];
                arr.copy_from_slice(key);
                di.set(i64::from_le_bytes(arr), offset);
            }
        }
    }

    /// 批量刷新 DirectIndex：检测连续 i64 key → set_batch，否则逐行 set。
    /// 与单条 [`refresh_direct_index`](Self::refresh_direct_index) 对应的批量版本。
    fn refresh_direct_index_batch(
        ns: &NamespaceRuntime,
        pairs: &[(Vec<u8>, Vec<u8>)],
        all_offsets: &[u64],
    ) {
        let di_guard = ns.direct_index.read();
        let Some(ref di) = *di_guard else {
            return;
        };
        // 快路径：全部 8-byte key 且连续递增 → 一次 set_batch
        if pairs.len() >= 2 && pairs[0].0.len() == 8 {
            let first_key = key_i64_le(&pairs[0].0);
            // 只检查首尾是否满足 stride=1（中间由 batch 保证连续）
            let last_key = key_i64_le(&pairs[pairs.len() - 1].0);
            if last_key == first_key + pairs.len() as i64 - 1 {
                di.set_batch(first_key, all_offsets);
                return;
            }
        }
        // 非连续或非 8-byte 首 key：逐行 set，但只持有一把读锁
        for (i, offset) in all_offsets.iter().enumerate() {
            if pairs[i].0.len() == 8 {
                di.set(key_i64_le(&pairs[i].0), *offset);
            }
        }
    }

    /// B69: 提取 VLog 分离判断 + payload 编码（消除 insert 与 insert_many 重复）
    fn encode_single_payload(&self, ns_id: u16, key: &[u8], value: &[u8]) -> EngineResult<Vec<u8>> {
        if self.vlog.should_separate(value.len()) {
            let vref = self.vlog.append(value)?;
            Ok(format::encode_vlog_insert_payload(
                ns_id,
                key,
                vref.segment_id,
                vref.offset,
                vref.value_len,
                0,
            )?)
        } else {
            Ok(format::encode_insert_payload(ns_id, key, value, 0, false)?)
        }
    }

    /// 向命名空间插入单条 key-value 记录。
    ///
    /// 写入路径：
    /// 1. 根据 value 长度决定走 VLog 分离存储或行内存储
    /// 2. 将编码后的 payload append 到 Region 日志
    /// 3. 通过 `index.replace` 更新主键哈希索引，区分新增/覆盖两种结果
    /// 4. 同步维护 live_keys、record_count、字段倒排索引
    /// 5. 若 namespace 启用了 DirectIndex 且 key 为 8 字节 i64，刷新 DirectIndex
    ///
    /// # 持久化保证
    ///
    /// `SyncPolicy::OnFlush` 不保证单条记录的即时 fsync：数据先进入 journal batch
    /// buffer，由 `commit_impl` 在记录完成后统一 flush+mark_committed。
    /// 崩溃恢复时 replay 从 last_committed 开始，不会丢失已提交记录。
    ///
    /// # 原子性保证（EXEC-006）
    ///
    /// 步骤 2-5 非原子：Region 日志已落盘但内存索引尚未更新时若进程崩溃，
    /// 重启后由 WAL replay（`open.rs` 恢复路径）重建全部索引，保证崩溃一致性。
    /// 运行时竞态窗口极短（步骤 3-5 顺序执行，无 I/O 阻塞），并发读可能
    /// 在窗口内看到主键索引已更新但字段倒排索引/ DirectIndex 尚未刷新——
    /// 这对查询语义无影响（key 已可见，仅字段过滤/范围扫描可能延迟一跳）。
    /// 如需严格运行时一致性，可引入 per-key 短锁串行化整个 insert 流程。
    ///
    /// - `ns_name`：目标命名空间
    /// - `key`：主键字节序列
    /// - `value`：值字节序列
    ///
    /// # 返回
    ///
    /// 成功返回该记录在 Region 中的起始 offset；命名空间不存在或底层写入失败时返回错误。
    ///
    /// # 覆盖语义
    ///
    /// 若 key 已存在，旧 offset 被新 offset 覆盖，并从字段索引中移除旧记录。
    pub fn insert(&self, ns_name: &str, key: &[u8], value: &[u8]) -> EngineResult<u64> {
        // B49 探针：GH 哨兵行（第一轮数据指纹）被写入 bitcask 时打点——
        // 直接抓幽灵写入者。env 门控零开销。
        if std::env::var("B48_PROBE").is_ok() && value.windows(2).any(|w| w == b"GH") && std::env::var("B48_BT").is_ok() {
            let bt = std::backtrace::Backtrace::force_capture();
            eprintln!("B49-GHWRITE ns={ns_name} key={:?} op=insert
{:?}", key, bt);
        } else if std::env::var("B48_PROBE").is_ok() && value.windows(2).any(|w| w == b"GH") {
            eprintln!("B49-GHWRITE ns={ns_name} key={:?} op=insert", key);
        }
        // F-1（BATCH-46）：读屏障——与 compact 的写锁互斥，防 reset+re-insert
        // 窗口内的写入被 swap 丢失。写写之间仍并发，无性能回归。
        // compact 的 re-insert 走 insert_unlocked（已持写锁，重入读锁会死锁）。
        let _wb = self
            .write_barrier
            .read()
            .map_err(|_| super::error::EngineError::Io(std::io::Error::other("write barrier poisoned")))?;
        self.insert_unlocked(ns_name, key, value)
    }

    /// insert 内核（无屏障）：compact 持 write_barrier 写锁的 re-insert 专用——
    /// compact 自身已独占写屏障，此路径再取读锁会同线程重入死锁。
    pub(crate) fn insert_unlocked(
        &self,
        ns_name: &str,
        key: &[u8],
        value: &[u8],
    ) -> EngineResult<u64> {
        let ns = self.get_ns_runtime(ns_name)?;

        // B69: 调用公共编码方法
        let payload = self.encode_single_payload(ns.id, key, value)?;

        let offset = self.regions.append(&payload)?;
        // H83: SAFETY — engine_ptr 指向 self（即 PksEngine），其生命周期覆盖整个闭包调用期间。
        // index.replace 的闭包在当前线程同步执行，不会跨线程或异步逃逸。
        // self 通过 Arc<PksEngine> 持有，保证在闭包执行期间指针始终有效。
        let engine_ptr = self as *const Self;
        let ns_id = ns.id;

        let result = ns.index.replace(key, offset, move |old_offset| unsafe {
            (*engine_ptr).key_at_offset(old_offset, ns_id)
        });

        match result {
            ReplaceResult::Inserted => {
                ns.live_keys.insert(key.to_vec());
                ns.record_count.fetch_add(1, Ordering::AcqRel);
                ns.field_indexes.write().insert_record(value, offset);
            }
            ReplaceResult::Replaced(old_offset) => {
                ns.live_keys.insert(key.to_vec());
                let mut fidx = ns.field_indexes.write();
                fidx.remove_by_ptr(old_offset);
                fidx.insert_record(value, offset);
            }
            ReplaceResult::NeedGrow => unreachable!("grow should be handled internally"),
        }
        // 刷新 DirectIndex：保证 update 路径也能被 get() 正确读到（修复 Plan 3 幂等性 bug）
        Self::refresh_direct_index(&ns, key, offset);
        Ok(offset)
    }

    /// 批量插入多条 key-value 记录，并同步维护字段倒排索引。
    ///
    /// 与逐条 [`insert`](Self::insert) 的差异：
    /// - 使用 `append_batch` 一次性提交所有 payload，减少 fsync/系统调用次数
    /// - 使用 `replace_batch` 批量更新主键索引
    /// - 一次性更新 live_keys、record_count、字段索引
    ///
    /// - `ns_name`：目标命名空间
    /// - `pairs`：待插入的 `(key, value)` 切片
    ///
    /// # 返回
    ///
    /// 成功返回每条记录对应的 offset 列表（顺序与 `pairs` 一致）；
    /// 输入为空时返回空 Vec；命名空间不存在或底层写入失败时返回错误。
    ///
    /// # 覆盖语义
    ///
    /// 已存在的 key 会被覆盖，旧 offset 对应的字段索引记录先 remove 再 insert。
    pub fn insert_many(
        &self,
        ns_name: &str,
        pairs: &[(Vec<u8>, Vec<u8>)],
    ) -> EngineResult<Vec<u64>> {
        if std::env::var("B48_PROBE").is_ok() {
            for (k, v) in pairs {
                if v.windows(2).any(|w| w == b"GH") {
                    eprintln!("B49-GHWRITE ns={ns_name} key={:?} op=insert_many", k);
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
            .map_err(|_| super::error::EngineError::Io(std::io::Error::other("write barrier poisoned")))?;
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

// ═══════════════════════════════════════════════════════════════════════
// R4 全量批（plan41-coverage-closure，2026-09-17）：engine KV 写路径——
// insert 覆盖语义 / insert_many 偏移对齐 + DirectIndex set_batch 快路径 /
// insert_many_raw 新增计数 / build_secondary_indexes 重建 / 幂等性回归锚
// （DirectIndex 刷新修复 Plan 3：update 后 get 读旧值）。
// ═══════════════════════════════════════════════════════════════════════
#[cfg(test)]
mod engine_insert_deep_tests {
    use super::*;
    use crate::bitcask::engine::PksEngine;

    fn engine() -> PksEngine {
        PksEngine::open_memory().unwrap()
    }
    fn key(k: i64) -> Vec<u8> {
        k.to_le_bytes().to_vec()
    }

    #[test]
    fn insert_new_key_visible_and_counted() {
        let e = engine();
        e.create_namespace("ns1").unwrap();
        let off = e.insert("ns1", &key(1), b"value-1").unwrap();
        assert!(off > 0, "offset 在帧头之后");
        assert_eq!(e.get("ns1", &key(1)).unwrap(), Some(b"value-1".to_vec()));
        assert_eq!(e.record_count("ns1").unwrap(), 1);
    }

    #[test]
    fn insert_same_key_overwrites_latest_visible() {
        // Plan 3 幂等性 bug 回归锚：DirectIndex 未刷新时 update 后 get 读旧值
        let e = engine();
        e.create_namespace_with_index("ns2", &["v".to_string()]).unwrap();
        let off1 = e.insert("ns2", &key(7), b"old").unwrap();
        let off2 = e.insert("ns2", &key(7), b"new").unwrap();
        assert!(off2 > off1, "覆盖写新 offset");
        assert_eq!(e.get("ns2", &key(7)).unwrap(), Some(b"new".to_vec()), "get 读到最新值");
        assert_eq!(e.record_count("ns2").unwrap(), 1, "覆盖不加计数");
    }

    #[test]
    fn insert_many_offsets_align_with_pairs() {
        let e = engine();
        e.create_namespace("ns3").unwrap();
        let pairs: Vec<(Vec<u8>, Vec<u8>)> =
            (1..=20).map(|i| (key(i), format!("v{i}").into_bytes())).collect();
        let offsets = e.insert_many("ns3", &pairs).unwrap();
        assert_eq!(offsets.len(), 20);
        // 逐 key 读回验证 offset 语义（值与 pairs 对齐）
        for (i, (k, v)) in pairs.iter().enumerate() {
            assert_eq!(
                e.get("ns3", k).unwrap().as_deref(),
                Some(v.as_slice()),
                "pairs[{i}] 值对齐"
            );
        }
        assert_eq!(e.record_count("ns3").unwrap(), 20);
    }

    #[test]
    fn insert_many_empty_and_overwrite_no_count() {
        let e = engine();
        e.create_namespace("ns4").unwrap();
        assert!(e.insert_many("ns4", &[]).unwrap().is_empty(), "空批空 Vec");
        let pairs = vec![(key(1), b"a".to_vec()), (key(2), b"b".to_vec())];
        e.insert_many("ns4", &pairs).unwrap();
        assert_eq!(e.record_count("ns4").unwrap(), 2);
        // 再批含 1 个已有 key + 1 个新 key：count 只加新
        let pairs2 = vec![(key(2), b"b2".to_vec()), (key(3), b"c".to_vec())];
        e.insert_many("ns4", &pairs2).unwrap();
        assert_eq!(e.record_count("ns4").unwrap(), 3, "覆盖不加计数");
        assert_eq!(e.get("ns4", &key(2)).unwrap(), Some(b"b2".to_vec()));
    }

    #[test]
    fn insert_many_raw_counts_only_new_keys() {
        let e = engine();
        e.create_namespace("ns5").unwrap();
        let pairs = vec![(key(1), b"a".to_vec()), (key(2), b"b".to_vec())];
        let inserted = e.insert_many_raw("ns5", &pairs).unwrap();
        assert_eq!(inserted, 2, "新增计数");
        // 重跑同批：全部覆盖 → 新增 0
        let again = e.insert_many_raw("ns5", &pairs).unwrap();
        assert_eq!(again, 0, "覆盖不计入新增");
        assert_eq!(e.record_count("ns5").unwrap(), 2);
        assert_eq!(e.insert_many_raw("ns5", &[]).unwrap(), 0, "空批 0");
    }

    #[test]
    fn raw_import_then_build_secondary_indexes() {
        // raw 导入（跳过字段索引）→ build_secondary_indexes 重建 → 条数=全量
        let e = engine();
        e.create_namespace("ns6").unwrap();
        let pairs: Vec<(Vec<u8>, Vec<u8>)> =
            (1..=100).map(|i| (key(i), format!("row-{i}").into_bytes())).collect();
        e.insert_many_raw("ns6", &pairs).unwrap();
        let rebuilt = e.build_secondary_indexes("ns6").unwrap();
        assert_eq!(rebuilt, 100, "重建条数 = 全量");
    }

    #[test]
    fn duplicate_namespace_rejected() {
        let e = engine();
        e.create_namespace("dup").unwrap();
        assert!(e.create_namespace("dup").is_err(), "同名 NamespaceExists");
    }

    #[test]
    fn insert_unknown_namespace_err() {
        let e = engine();
        assert!(e.insert("no_such_ns", &key(1), b"v").is_err());
    }
}
