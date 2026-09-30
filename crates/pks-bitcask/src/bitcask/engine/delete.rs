use super::error::EngineResult;
use crate::bitcask::format;
use std::sync::atomic::Ordering;

impl super::PksEngine {
    /// 读取 key 当前的 record_ptr（版本号；append-only 下单调）。
    /// 供 rotate 清理在移除 hot_region 元数据前做版本预检（P1-S1）。
    pub fn current_ptr(&self, ns_name: &str, key: &[u8]) -> Option<u64> {
        self.get_ns_runtime(ns_name)
            .ok()
            .and_then(|ns| ns.index.get(key))
    }

    /// 条件删除（P1-S1，codeview 2026-09-27）：仅当 key 的当前 record_ptr
    /// 仍等于 `expected_ptr`（扫描时刻版本）时才删除。
    ///
    /// 与 `remove` 的关键差异：**版本已变时不写墓碑、不动索引，直接返回
    /// `Ok(false)`**——rotate 场景下 scan→cleanup 窗口内的并发新写必须
    /// 原样保留（新值尚未进 pax，删掉即丢更新，重启才回来）。版本一致时
    /// 走与 `remove` 相同的墓碑先行 + CAS + 竞态重放路径（残留 TOCTOU 由
    /// CAS 关闭，重放保证 journal 序收敛）。
    pub fn remove_if_ptr(&self, ns_name: &str, key: &[u8], expected_ptr: u64) -> EngineResult<bool> {
        // F-1（BATCH-46）：读屏障——与 compact 写锁互斥（同 remove 注释）
        let _wb = self
            .write_barrier
            .read()
            .map_err(|_| super::error::EngineError::Io(std::io::Error::other("write barrier poisoned")))?;
        let ns = self.get_ns_runtime(ns_name)?;
        // 版本预检：scan 后已有并发写 → 跳过（不写墓碑！新值留给下轮 rotate）。
        if ns.index.get(key) != Some(expected_ptr) {
            return Ok(false);
        }
        let payload = format::encode_remove_payload(ns.id, key)?;
        self.regions.append(&payload)?; // 先持久化墓碑
        // CAS 关闭残留窗口（预检后、墓碑前仍有并发 insert 的可能）。
        let removed = ns.index.remove(key, |cur| cur == expected_ptr);
        if removed.is_some() {
            ns.live_keys.remove(key);
            ns.record_count.fetch_sub(1, Ordering::AcqRel);
            ns.field_indexes.write().remove_by_ptr(expected_ptr);
            if key.len() == 8 {
                let di_guard = ns.direct_index.read();
                if let Some(ref di) = *di_guard {
                    let k = i64::from_le_bytes([key[0], key[1], key[2], key[3], key[4], key[5], key[6], key[7]]);
                    di.mark_removed(k);
                }
            }
            Ok(true)
        } else {
            // CAS 竞态失败：并发 insert 的新值记录先于本墓碑落盘，重放当前值
            // 消除 replay 误杀（与 remove 同策略）。
            if let Ok(Some(current)) = self.get(ns_name, key) {
                let name = ns.name.clone();
                if let Err(e) = self.insert_unlocked(&name, key, &current) {
                    tracing::warn!(error = %e, "remove_if_ptr: replay of current value after CAS race failed (in-memory state correct; tombstone may kill it on replay)");
                }
            }
            Ok(false)
        }
    }

    pub fn remove(&self, ns_name: &str, key: &[u8]) -> EngineResult<bool> {
        // F-1（BATCH-46）：读屏障——与 compact 写锁互斥（同 insert 注释）
        let _wb = self
            .write_barrier
            .read()
            .map_err(|_| super::error::EngineError::Io(std::io::Error::other("write barrier poisoned")))?;
        let ns = self.get_ns_runtime(ns_name)?;
        let old_offset = ns.index.get(key);
        if let Some(old_offset) = old_offset {
            let payload = format::encode_remove_payload(ns.id, key)?;
            self.regions.append(&payload)?; // 先持久化墓碑
            // 🔴 CAS 式删除（codeview 2026-09-27 P1-S2）：只移除"仍是本次读到的
            // 那一条"的索引条目。修复前 `|_| true` 会把 L13 读快照之后、本删除
            // 之前并发 insert 写入的新版本误删（新值在 bitcask 不可见，get 落回
            // pax 旧值，直到重启 replay 才回来）。bitcask journal append-only、
            // offset 单调递增 ⇒ 当前 offset == old_offset ⇔ 版本未变。
            let removed = ns.index.remove(key, |cur| cur == old_offset);
            if removed.is_some() {
                ns.live_keys.remove(key);
                ns.record_count.fetch_sub(1, Ordering::AcqRel);
                ns.field_indexes.write().remove_by_ptr(old_offset);
                // 必须同步清理 direct_index：get 路径优先查 direct_index，
                // 若不清理，删除后 get 仍会通过 di 里的旧 offset 读到已删除的值。
                // 仅 i64 主键（8 字节）且 direct_index 已启用时才需处理。
                if key.len() == 8 {
                    let di_guard = ns.direct_index.read();
                    if let Some(ref di) = *di_guard {
                        // Safe: key.len() == 8 ensures all byte accesses valid
                        let k = i64::from_le_bytes([key[0], key[1], key[2], key[3], key[4], key[5], key[6], key[7]]);
                        di.mark_removed(k);
                    }
                }
                Ok(true)
            } else {
                // 版本已变（CAS 失败）：并发 insert 写入的新值记录先于本墓碑落盘，
                // 崩溃 replay 时墓碑会误杀新值。在墓碑之后重放当前值，保证
                // "journal 追加序 = 内存终态"收敛。
                // get 不取 write_barrier（读路径无屏障），此处持读屏障调用安全；
                // insert_unlocked 是无屏障内核，同 insert/compact 注释。
                if let (Ok(Some(current)), name) = (self.get(ns_name, key), ns.name.clone()) {
                    if let Err(e) = self.insert_unlocked(&name, key, &current) {
                        tracing::warn!(error = %e, "remove: replay of current value after CAS race failed (in-memory state correct; tombstone may kill it on replay)");
                    }
                }
                Ok(true)
            }
        } else {
            Ok(false)
        }
    }
}

#[cfg(test)]
mod p1s1_tests {
    //! P1-S1（codeview 2026-09-27）：remove_if_ptr 版本门禁——scan 后被并发
    //! 重写的 key 不得删除（rotate 丢更新防护的引擎侧原语）。
    use crate::bitcask::engine::PksEngine;

    #[test]
    fn remove_if_ptr_skips_stale_version_and_deletes_current() {
        let e = PksEngine::open_memory().expect("open_memory");
        e.create_namespace("t").expect("ns");
        e.insert("t", b"k1", b"v1").expect("insert v1");
        let p1 = e.current_ptr("t", b"k1").expect("ptr after v1");

        // scan 后并发重写：版本前进 → 旧 ptr 删除被跳过，新值原样保留
        e.insert("t", b"k1", b"v2").expect("insert v2");
        assert!(
            !e.remove_if_ptr("t", b"k1", p1).expect("remove_if_ptr"),
            "旧版本 ptr 应跳过删除（P1-S1）"
        );
        assert_eq!(
            e.get("t", b"k1").expect("get").as_deref(),
            Some(b"v2".as_ref()),
            "并发新写必须保留"
        );
        assert_eq!(
            e.current_ptr("t", b"k1"),
            e.current_ptr("t", b"k1").filter(|&p| p != p1),
            "版本应已前进"
        );

        // 当前版本 ptr → 删除成功
        let p2 = e.current_ptr("t", b"k1").expect("ptr after v2");
        assert!(e.remove_if_ptr("t", b"k1", p2).expect("remove current"));
        assert!(e.get("t", b"k1").expect("get after remove").is_none());
    }

    #[test]
    fn remove_if_ptr_missing_key_is_noop() {
        let e = PksEngine::open_memory().expect("open_memory");
        e.create_namespace("t").expect("ns");
        assert!(
            !e.remove_if_ptr("t", b"ghost", 42).expect("missing key"),
            "不存在的 key 返回 false"
        );
        assert_eq!(e.current_ptr("t", b"ghost"), None);
    }
}
