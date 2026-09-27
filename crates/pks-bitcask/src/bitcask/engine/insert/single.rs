//! 单条写入（自 insert.rs 1:1 下沉）：direct_index 刷新 + encode + insert/insert_unlocked。

use super::super::error::{EngineError, EngineResult};
use super::super::namespace::NamespaceRuntime;
use crate::bitcask::format;
use crate::bitcask::index::{ReplaceResult, thread_shard_index};
use std::sync::atomic::Ordering;

use super::super::PksEngine;

impl super::super::PksEngine {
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
    pub(crate) fn refresh_direct_index(ns: &NamespaceRuntime, key: &[u8], offset: u64) {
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
    pub(crate) fn refresh_direct_index_batch(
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
    pub(crate) fn encode_single_payload(&self, ns_id: u16, key: &[u8], value: &[u8]) -> EngineResult<Vec<u8>> {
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
            .map_err(|_| super::super::error::EngineError::Io(std::io::Error::other("write barrier poisoned")))?;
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
}

/// 将 8 字节小端 key 解释为 i64（调用方保证 `key.len() == 8`，不足补 0）。
fn key_i64_le(key: &[u8]) -> i64 {
    i64::from_le_bytes(key[..].try_into().unwrap_or([0u8; 8]))
}
