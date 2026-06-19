use super::error::EngineResult;
use super::namespace::NamespaceRuntime;
use crate::storage::bitcask::format;
use crate::storage::bitcask::index::ReplaceResult;
use std::sync::atomic::Ordering;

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

    pub fn insert(&self, ns_name: &str, key: &[u8], value: &[u8]) -> EngineResult<u64> {
        let ns = self.get_ns_runtime(ns_name)?;

        let payload = if self.vlog.should_separate(value.len()) {
            let vref = self.vlog.append(value)?;
            format::encode_vlog_insert_payload(
                ns.id,
                key,
                vref.segment_id,
                vref.offset,
                vref.value_len,
                0,
            )?
        } else {
            format::encode_insert_payload(ns.id, key, value, 0, false)?
        };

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
                ns.live_keys.write().insert(key.to_vec());
                ns.record_count.fetch_add(1, Ordering::AcqRel);
                // A90: 使用 fidx_worker 异步更新字段索引，避免阻塞写入
                let _ = self.fidx_sender.send((
                    ns_id,
                    super::fidx_worker::FidxMsg::Insert(value.to_vec(), offset),
                ));
            }
            ReplaceResult::Replaced(old_offset) => {
                ns.live_keys.write().insert(key.to_vec());
                // A90: 使用 fidx_worker 异步更新字段索引，避免阻塞写入
                let _ = self.fidx_sender.send((
                    ns_id,
                    super::fidx_worker::FidxMsg::Replace(old_offset, value.to_vec(), offset),
                ));
            }
            ReplaceResult::NeedGrow => unreachable!("grow should be handled internally"),
        }
        // 刷新 DirectIndex：保证 update 路径也能被 get() 正确读到（修复 Plan 3 幂等性 bug）
        Self::refresh_direct_index(&ns, key, offset);
        Ok(offset)
    }

    pub fn insert_many(
        &self,
        ns_name: &str,
        pairs: &[(Vec<u8>, Vec<u8>)],
    ) -> EngineResult<Vec<u64>> {
        if pairs.is_empty() {
            return Ok(Vec::new());
        }

        let ns = self.get_ns_runtime(ns_name)?;
        let ns_id = ns.id;

        let mut encoded_payloads: Vec<Vec<u8>> = Vec::with_capacity(pairs.len());
        for (key, value) in pairs {
            // A88: 批量插入也检查 VLog 分离，与单条 insert 保持一致
            let payload = if self.vlog.should_separate(value.len()) {
                let vref = self.vlog.append(value)?;
                format::encode_vlog_insert_payload(
                    ns_id,
                    key,
                    vref.segment_id,
                    vref.offset,
                    vref.value_len,
                    0,
                )?
            } else {
                format::encode_insert_payload(ns_id, key, value, 0, false)?
            };
            encoded_payloads.push(payload);
        }

        let payload_refs: Vec<&[u8]> = encoded_payloads.iter().map(|p| p.as_slice()).collect();
        let batch = self.regions.append_batch(&payload_refs)?;

        let index_items: Vec<(&[u8], u64)> = pairs
            .iter()
            .enumerate()
            .map(|(i, (key, _))| (key.as_slice(), batch.offsets[i]))
            .collect();

        // H83: SAFETY — 同上，engine_ptr 在闭包同步执行期间始终有效
        let engine_ptr = self as *const Self;
        let results = ns
            .index
            .replace_batch(&index_items, move |old_offset| unsafe {
                (*engine_ptr).key_at_offset(old_offset, ns_id)
            });

        let mut new_key_indices: Vec<usize> = Vec::new();
        let mut fidx_inserts: Vec<(usize, u64)> = Vec::new();
        let mut fidx_replaces: Vec<(u64, usize, u64)> = Vec::new();

        for (i, result) in results {
            match result {
                ReplaceResult::Inserted => {
                    new_key_indices.push(i);
                    fidx_inserts.push((i, batch.offsets[i]));
                }
                ReplaceResult::Replaced(old_offset) => {
                    fidx_replaces.push((old_offset, i, batch.offsets[i]));
                }
                ReplaceResult::NeedGrow => unreachable!("grow should be handled internally"),
            }
        }

        if !new_key_indices.is_empty() {
            let mut keys_guard = ns.live_keys.write();
            for &i in &new_key_indices {
                keys_guard.insert(pairs[i].0.clone());
            }
            ns.record_count
                .fetch_add(new_key_indices.len() as u64, Ordering::AcqRel);
        }

        for (old_offset, pair_idx, new_offset) in &fidx_replaces {
            // A90: 使用 fidx_worker 异步更新字段索引，避免阻塞写入
            let _ = self.fidx_sender.send((
                ns_id,
                super::fidx_worker::FidxMsg::Replace(
                    *old_offset,
                    pairs[*pair_idx].1.clone(),
                    *new_offset,
                ),
            ));
        }
        for (pair_idx, offset) in &fidx_inserts {
            // A90: 使用 fidx_worker 异步更新字段索引，避免阻塞写入
            let _ = self.fidx_sender.send((
                ns_id,
                super::fidx_worker::FidxMsg::Insert(pairs[*pair_idx].1.clone(), *offset),
            ));
        }

        // A92: insert_many 现已通过 fidx_worker 异步更新 field_indexes，与单条 insert 行为一致。
        // 批量插入后立即可通过二级索引查询到新数据（最终一致性）。
        tracing::debug!(
            ns_id,
            insert_count = fidx_inserts.len(),
            replace_count = fidx_replaces.len(),
            "insert_many: fidx 同步更新完成"
        );

        // 刷新 DirectIndex：与单条 insert 保持一致，保证批量写入后 get() 路径正确
        for (i, offset) in batch.offsets.iter().enumerate() {
            Self::refresh_direct_index(&ns, &pairs[i].0, *offset);
        }

        Ok(batch.offsets.clone())
    }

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

        let payload_refs: Vec<&[u8]> = encoded_payloads.iter().map(|p| p.as_slice()).collect();
        let batch = self.regions.append_batch(&payload_refs)?;

        let mut count: u64 = 0;
        for (i, (key, _value)) in pairs.iter().enumerate() {
            let offset = batch.offsets[i];
            // H83: SAFETY — 同上，engine_ptr 在闭包同步执行期间始终有效
            let engine_ptr = self as *const Self;
            let result = ns.index.replace(key, offset, move |old_offset| unsafe {
                (*engine_ptr).key_at_offset(old_offset, ns_id)
            });
            if matches!(result, ReplaceResult::Inserted) {
                count += 1;
            }
        }

        if count > 0 {
            ns.record_count.fetch_add(count, Ordering::AcqRel);
        }

        Ok(count)
    }

    pub fn build_secondary_indexes(&self, ns_name: &str) -> EngineResult<u64> {
        let ns = self.get_ns_runtime(ns_name)?;
        let ns_id = ns.id;
        let mut count: u64 = 0;

        let mut fidx = ns.field_indexes.write();
        let mut keys_guard = ns.live_keys.write();

        ns.index.for_each_entry(|_key, offset| {
            if let Ok((key, value)) = self.read_kv_at(offset, ns_id) {
                fidx.insert_record(&value, offset);
                keys_guard.insert(key);
                count += 1;
            }
        });

        Ok(count)
    }
}
