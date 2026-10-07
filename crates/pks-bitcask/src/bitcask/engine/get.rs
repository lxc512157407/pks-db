use super::error::EngineResult;
use super::namespace::NamespaceRuntime;
use crate::bitcask::vlog::ScanMode;

impl super::PksEngine {
    pub fn get(&self, ns_name: &str, key: &[u8]) -> EngineResult<Option<Vec<u8>>> {
        // OPT-1: 点查路径禁用 mmap 预读，减少 eMMC 带宽浪费。
        // Redis 线优化（wire_compare 2026-10-07）：madvise 只在 Linux/Android
        // 生效，且内核对同一映射重复 madvise 本就近幂等——每命令全 region
        // 遍历抢锁是 Windows/ephemeral 点查热路径的纯损耗（ephemeral 无 mmap
        // 直接短路，持久模式 8 shards × 每 GET 一次 RwLock 读）。改为
        // 惰性一次性：首个 get 设置后 AtomicBool 记账，后续命令零开销。
        // 语义：全生命期 PointLookup 提示不变（RESP/KV 点查负载形态稳定；
        // 分析扫描走 scan 路径自己的 advise，不受影响）。
        if !self.point_advise_done.load(std::sync::atomic::Ordering::Acquire) {
            let _ = self.regions.advise_all(ScanMode::PointLookup);
            let _ = self.vlog.advise_access_pattern(ScanMode::PointLookup);
            self.point_advise_done.store(true, std::sync::atomic::Ordering::Release);
        }

        self.get_inner(ns_name, key)
    }

    /// ns 已解析的裸读（scan.rs 批量回放用）：无 direct_index 短路、
    /// miss 提前返回零 region 访问，命中走 read_value_at。
    pub(crate) fn get_raw(
        &self,
        ns: &NamespaceRuntime,
        key: &[u8],
    ) -> EngineResult<Option<Vec<u8>>> {
        let offset = match ns.index.get(key) {
            Some(off) => off,
            None => return Ok(None),
        };
        self.read_value_at(offset, ns.id)
    }

    /// get/get_many 共享的判定链（29-🟠-12 MGET 对齐）：direct_index 8 字节
    /// 短路 → 哈希索引 miss 提前返回（零 region 访问）→ 命中走 read_value_at。
    /// 修复前 get_many→get_raw 恒走 read_value_at，miss 也付 region
    /// RwLock + 解析（MGET 对 Redis 0.60x 的主要价差——miss 密集负载下）。
    pub(crate) fn get_inner(&self, ns_name: &str, key: &[u8]) -> EngineResult<Option<Vec<u8>>> {
        let ns = self.get_ns_runtime(ns_name)?;

        if key.len() == 8 {
            let di_guard = ns.direct_index.read();
            if let Some(ref di) = *di_guard {
                // Safe: key.len() == 8 ensures try_into() succeeds
                let k = i64::from_le_bytes([key[0], key[1], key[2], key[3], key[4], key[5], key[6], key[7]]);
                if let Some(off) = di.get(k) {
                    return self.read_value_at(off, ns.id);
                }
                // DirectIndex 未命中（key 超出容量或 open 后新插入），回退到哈希索引
            }
        }

        let offset = match ns.index.get(key) {
            Some(off) => off,
            None => return Ok(None),
        };
        self.read_value_at(offset, ns.id)
    }


    /// 批量值读（plan56 P1-③ MGET）：payload_offsets 按 region 分组、每组
    /// 一次 journal 锁（ephemeral Mem 模式下 read_value_at 逐 key 各取一次
    /// writer 锁 + flush_batch——MGET 的 N key = N 次锁是价差主源）。
    /// 解码语义与 read_value_at 快路径逐字一致：ns 校验 → inline/vlog 分流；
    /// TTL 检查锁外逐项补做（自带 read_at，与批量锁无交叉）。单项失败落
    /// None 不拖垮整批（对齐 read_value_at 逐项容错）。零拷贝快路径失败
    /// 的项回退单key read_value_at（罕见——initial_read 4.4KB 内的值）。
    pub(crate) fn read_many_value_at(
        &self,
        payload_offsets: &[u64],
        expected_ns: u16,
    ) -> EngineResult<Vec<Option<Vec<u8>>>> {
        let header_size = 1 + 2 + 2;
        let initial_read = header_size + 256 + 4 + 4096;
        // 分组：region_id → [(全局下标, offset)]
        let mut groups: std::collections::BTreeMap<u16, Vec<(usize, u64)>> =
            std::collections::BTreeMap::new();
        for (gi, &ptr) in payload_offsets.iter().enumerate() {
            let (rid, off) = crate::bitcask::region::helpers::unpack_record_ptr(ptr);
            groups.entry(rid).or_default().push((gi, off));
        }
        let mut out: Vec<Option<Vec<u8>>> = (0..payload_offsets.len()).map(|_| None).collect();
        let mut fallback: Vec<usize> = Vec::new(); // 零拷贝失败待回退的全局下标
        for (rid, items) in groups {
            let reads: Vec<(u64, usize)> = items.iter().map(|(_, o)| (*o, initial_read)).collect();
            let gis: Vec<usize> = items.iter().map(|(g, _)| *g).collect();
            let results = self.regions.read_many_zero_copy_by_region(
                rid,
                &reads,
                |_i, slice| -> Option<Vec<u8>> {
                    // —— 与 read_value_at 快路径同语义的解码（三层 Option 压一层：
                    // Some=值；None=切片不足或解码 miss → 回退单 key 路径重读，
                    // 单 key 重读对真 miss 会自然返回 None，无正确性差异）——
                    if slice.len() < header_size {
                        return None;
                    }
                    let record_type = crate::secure_record::provider_utils::clear_encrypted_tag(slice[0]);
                    if u16::from_le_bytes([slice[1], slice[2]]) != expected_ns {
                        return None;
                    }
                    let key_len = u16::from_le_bytes([slice[3], slice[4]]) as usize;
                    let decoded = if record_type == crate::bitcask::format::TAG_VLOG_INSERT {
                        self.zero_copy_vlog_value(slice, header_size, key_len)
                    } else if record_type == crate::bitcask::format::TAG_INSERT {
                        self.zero_copy_inline_value(slice, header_size, key_len)
                    } else {
                        None
                    };
                    decoded.flatten()
                },
            )?;
            for (k, r) in results.into_iter().enumerate() {
                match r {
                    Some(Some(v)) => out[gis[k]] = Some(v),
                    _ => fallback.push(gis[k]), // 闭包 None（miss/切片不足）或锁内异常：单 key 回退
                }
            }
        }
        // TTL 逐项检查（锁外；命中项才需要）+ 回退项
        for gi in 0..payload_offsets.len() {
            if let Some(_v) = &out[gi] {
                let ptr = payload_offsets[gi];
                let (rid, off) = crate::bitcask::region::helpers::unpack_record_ptr(ptr);
                let _ = rid;
                // TTL 元信息重读（record_type/key_len 与解码时一致——直接
                // 用 check_not_expired 的自读语义）
                let header = self.regions.read_at(off, header_size + 2);
                if let Ok(h) = header {
                    if h.len() >= header_size {
                        let record_type =
                            crate::secure_record::provider_utils::clear_encrypted_tag(h[0]);
                        let key_len = u16::from_le_bytes([h[3], h[4]]) as usize;
                        if !self.check_not_expired(off, key_len, record_type, expected_ns)? {
                            out[gi] = None;
                        }
                    }
                }
            }
        }
        for gi in fallback {
            out[gi] = self.read_value_at(payload_offsets[gi], expected_ns)?;
        }
        Ok(out)
    }

    pub fn get_many(&self, ns_name: &str, keys: &[&[u8]]) -> EngineResult<Vec<(Vec<u8>, Vec<u8>)>> {
        // OPT-1 advise 每批一次（修复前逐 key 调 get_raw 连 advise 都没有，
        // 但 read_value_at 内的 region 锁争用是逐 key 的——本循环主要省的是
        // miss key 的 region 访问：index miss 提前返回，零 region 锁）。
        let _ = self.regions.advise_all(ScanMode::PointLookup);
        let _ = self.vlog.advise_access_pattern(ScanMode::PointLookup);
        let ns = self.get_ns_runtime(ns_name)?;
        let mut results = Vec::with_capacity(keys.len());
        for key in keys {
            if let Some(value) = self.get_inner_ns(&ns, key)? {
                results.push((key.to_vec(), value));
            }
        }
        Ok(results)
    }

    /// get_inner 的 ns 已解析变体（get_many 批量免重复 ns 查找）
    fn get_inner_ns(&self, ns: &NamespaceRuntime, key: &[u8]) -> EngineResult<Option<Vec<u8>>> {
        if key.len() == 8 {
            let di_guard = ns.direct_index.read();
            if let Some(ref di) = *di_guard {
                let k = i64::from_le_bytes([key[0], key[1], key[2], key[3], key[4], key[5], key[6], key[7]]);
                if let Some(off) = di.get(k) {
                    return self.read_value_at(off, ns.id);
                }
            }
        }
        let offset = match ns.index.get(key) {
            Some(off) => off,
            None => return Ok(None),
        };
        self.read_value_at(offset, ns.id)
    }

    /// 保位批量读（29-🟠-12 MGET）：返回与 keys 等长、按输入序对齐的
    /// Option 数组——重复 key 各自返回（Redis MGET 语义），miss 占位 None，
    /// 调用方零中转。
    pub fn get_many_option(
        &self,
        ns_name: &str,
        keys: &[&[u8]],
    ) -> EngineResult<Vec<Option<Vec<u8>>>> {
        let _ = self.regions.advise_all(ScanMode::PointLookup);
        let _ = self.vlog.advise_access_pattern(ScanMode::PointLookup);
        let ns = self.get_ns_runtime(ns_name)?;
        // plan56 P1-③ 批量合并读：index 定位（无锁）+ offsets 分组单锁值读
        //（ephemeral 下 N 次 writer 锁 → 每 region 1 次）。direct_index 的
        // 8 字节短路不进批量面（量少），命不中回退逐 key。
        let mut offsets: Vec<u64> = Vec::with_capacity(keys.len());
        let mut miss: Vec<bool> = vec![false; keys.len()];
        let mut any_hit = false;
        for (i, key) in keys.iter().enumerate() {
            if key.len() == 8 {
                let di_guard = ns.direct_index.read();
                if let Some(ref di) = *di_guard {
                    let k = i64::from_le_bytes([
                        key[0], key[1], key[2], key[3], key[4], key[5], key[6], key[7],
                    ]);
                    if let Some(off) = di.get(k) {
                        offsets.push(off);
                        any_hit = true;
                        continue;
                    }
                }
            }
            if let Some(off) = ns.index.get(key) {
                offsets.push(off);
                any_hit = true;
            } else {
                offsets.push(0); // 占位（miss[i]=true 标记）
                miss[i] = true;
            }
        }
        if !any_hit {
            return Ok(vec![None; keys.len()]);
        }
        let mut vals = self.read_many_value_at(&offsets, ns.id)?;
        for (i, m) in miss.into_iter().enumerate() {
            if m {
                vals[i] = None;
            }
        }
        Ok(vals)
    }
}
