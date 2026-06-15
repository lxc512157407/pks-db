//! 鏍稿績鍘嬬缉缁撴瀯妯″潡
//!
//! 鍖呭惈 CompressedIdList锛堟帓搴忓樊鍒?+ 浣嶆墦鍖呭帇缂╁垪琛級銆?
//! PrefixSumIndex锛堝墠缂€鍜屽姞閫熼殢鏈鸿闂储寮曪級鍜?CompressedIdIter锛堣凯浠ｅ櫒锛夈€?
//!
//! 鍘嬬缉娴佺▼锛氭帓搴?鈫?宸垎缂栫爜 鈫?浣嶆墦鍖?
//! 鍒╃敤璁烘枃鏍稿績娲炲療锛氶偦灞呭垪琛ㄤ腑鐨?ID 椤哄簭涓嶅奖鍝嶆悳绱㈢粨鏋滐紝
//! 鍥犳鍙互閲嶆帓涓烘渶浼樼紪鐮侀『搴忋€?

use super::bitpack::{bitpack, bitunpack, bitunpack_one, bitunpack_range};

/// 鍘嬬缉鍚庣殑 ID 鍒楄〃
#[derive(Debug, Clone)]
pub struct CompressedIdList {
    /// 鎺掑簭鍚庣殑鏈€灏忓€硷紙宸垎鍩哄噯锛?
    pub(super) base: u64,
    /// 浣嶆墦鍖呮暟鎹細姣忎釜宸垎鍊肩敤 bits_per_id 浣嶅瓨鍌?
    pub(super) packed: Vec<u64>,
    /// 姣忎釜宸垎鍊肩殑浣嶆暟
    pub(super) bits_per_id: u8,
    /// 鍏冪礌鏁伴噺
    pub(super) len: u32,
    /// O(1) 璁块棶鍓嶇紑鍜岀紦瀛橈紙compress 鏃朵竴娆℃€ф瀯寤猴級
    pub(super) prefix_sum: Option<PrefixSumIndex>,
}

impl CompressedIdList {
    /// 鍘嬬缉涓€缁?ID锛堟帓搴忔棤鍏虫€?鈫?鎺掑簭 + 宸垎 + 浣嶆墦鍖咃級
    ///
    /// 鍒╃敤璁烘枃鏍稿績娲炲療锛氶偦灞呭垪琛ㄤ腑鐨?ID 椤哄簭涓嶅奖鍝嶆悳绱㈢粨鏋滐紝
    /// 鍥犳鍙互閲嶆帓涓烘渶浼樼紪鐮侀『搴忥紙鍗囧簭 鈫?宸垎 鈫?灏忓€硷級
    pub fn compress(ids: &[u64]) -> Self {
        if ids.is_empty() {
            return Self {
                base: 0,
                packed: Vec::new(),
                bits_per_id: 0,
                len: 0,
                prefix_sum: None,
            };
        }

        // 鎺掑簭浣垮樊鍒嗘渶灏忓寲锛堣鏂?Section 3: ordering invariance锛?
        let mut sorted: Vec<u64> = ids.to_vec();
        sorted.sort_unstable();

        let base = sorted[0];

        // 宸垎缂栫爜锛氬瓨鍌?base + delta_0, delta_1, ...
        let mut deltas: Vec<u64> = Vec::with_capacity(sorted.len());
        deltas.push(0); // 绗竴涓厓绱犵浉瀵?base 鐨勫樊鍒嗕负 0
        for i in 1..sorted.len() {
            deltas.push(sorted[i] - sorted[i - 1]);
        }

        // 鎵炬渶澶у樊鍒嗗€间互纭畾浣嶅
        let max_delta = *deltas.iter().max().unwrap_or(&0);
        let bits_per_id = if max_delta == 0 {
            0
        } else {
            64 - max_delta.leading_zeros() as u8
        };

        // 浣嶆墦鍖咃細灏嗘墍鏈夊樊鍒嗗€肩揣鍑戝瓨鍌?
        let packed = if bits_per_id == 0 {
            Vec::new()
        } else {
            bitpack(&deltas, bits_per_id)
        };

        // A31: compress 鏃朵竴娆℃€ф瀯寤哄墠缂€鍜岋紝get() 鐩存帴 O(1)
        let prefix_sum = if bits_per_id > 0 && ids.len() > 1 {
            let mut sums = Vec::with_capacity(sorted.len());
            let mut sum = 0u64;
            for d in &deltas {
                sum += d;
                sums.push(sum);
            }
            Some(PrefixSumIndex {
                base,
                prefix_sums: sums,
            })
        } else {
            None
        };

        Self {
            base,
            packed,
            bits_per_id,
            len: ids.len() as u32,
            prefix_sum,
        }
    }

    /// 瑙ｅ帇涓哄師濮?ID 鍒楄〃锛堟仮澶嶄负鏈帓搴忕殑鍘熷杈撳叆锛?
    ///
    /// 娉ㄦ剰锛氱敱浜庢帓搴忔棤鍏虫€э紝杩斿洖鐨勬槸鎺掑簭鍚庣殑 ID锛屼絾鎼滅储缁撴灉涓嶅彈褰卞搷
    pub fn decompress(&self) -> Vec<u64> {
        if self.len == 0 {
            return Vec::new();
        }

        if self.bits_per_id == 0 {
            // 鎵€鏈?ID 鐩稿悓
            return vec![self.base; self.len as usize];
        }

        let deltas = bitunpack(&self.packed, self.bits_per_id, self.len as usize);

        // 宸垎瑙ｇ爜锛氱疮鍔犳仮澶嶆帓搴忓悗鐨?ID
        // deltas[0] == 0锛堥鍏冪礌鐩稿 base 鐨勫樊鍒嗭級锛屾晠棣栨绱姞寰楀埌 base
        let mut result = Vec::with_capacity(self.len as usize);
        let mut current = self.base;
        for delta in deltas {
            current += delta;
            result.push(current);
        }
        result
    }

    /// 闅忔満璁块棶锛氳В鍘嬬 index 涓?ID 鈥?O(1)
    ///
    /// compress 鏃跺凡鏋勫缓鍓嶇紑鍜岀紦瀛橈紝鐩存帴 O(1) 鏌ヨ銆?
    pub fn get(&self, index: usize) -> u64 {
        if index >= self.len as usize {
            return 0;
        }

        if self.bits_per_id == 0 {
            return self.base;
        }

        // A31: 浣跨敤 compress 鏃堕璁＄畻鐨勫墠缂€鍜岋紝O(1) 闅忔満璁块棶
        if let Some(ref ps) = self.prefix_sum {
            return ps.get(index);
        }

        // fallback: O(n) 宸垎绱姞锛堜笉搴斿埌杈炬璺緞锛?
        let mut val = self.base;
        for i in 0..=index {
            let d = bitunpack_one(&self.packed, self.bits_per_id, i);
            if i > 0 {
                val += d;
            }
        }
        val
    }

    /// 鎵归噺闅忔満璁块棶锛氳В鍘嬫寚瀹氳寖鍥寸殑 ID
    ///
    /// 姣?get() 閫愪釜璋冪敤鏇撮珮鏁堬紝鍒╃敤浣嶈В鍖呯殑杩炵画鎬?
    pub fn get_range(&self, start: usize, end: usize) -> Vec<u64> {
        let end = end.min(self.len as usize);
        if start >= end {
            return Vec::new();
        }

        if self.bits_per_id == 0 {
            return vec![self.base; end - start];
        }

        let deltas = bitunpack_range(&self.packed, self.bits_per_id, start, end);

        // 宸垎绱姞锛氶渶瑕?start 涔嬪墠鐨勫墠缂€鍜?
        let mut prefix = self.base;
        for i in 0..start {
            prefix += bitunpack_one(&self.packed, self.bits_per_id, i);
        }

        let mut result = Vec::with_capacity(end - start);
        let mut current = prefix;
        for delta in deltas {
            result.push(current);
            current += delta;
        }
        result
    }

    /// 杩斿洖鍏冪礌鏁伴噺
    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// 杩斿洖鏄惁涓虹┖
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// 杩斿洖鍘嬬缉鍚庡唴瀛樺崰鐢紙瀛楄妭锛?
    pub fn compressed_size(&self) -> usize {
        self.packed.len() * 8 + 8 + 1 + 4
    }

    /// 杩斿洖鍘熷鍐呭瓨鍗犵敤锛堝瓧鑺傦級
    pub fn original_size(&self) -> usize {
        self.len as usize * 8
    }

    /// 杩斿洖鍘嬬缉姣?
    pub fn compression_ratio(&self) -> f64 {
        if self.original_size() == 0 {
            return 1.0;
        }
        self.original_size() as f64 / self.compressed_size() as f64
    }

    /// 杩唬鍣細椤哄簭瑙ｅ帇鎵€鏈?ID
    pub fn iter(&self) -> CompressedIdIter<'_> {
        CompressedIdIter {
            list: self,
            pos: 0,
            current: self.base,
        }
    }

    /// 鍓嶇紑鍜岀紦瀛橈紝鍔犻€熼殢鏈鸿闂?
    ///
    /// 鍦?HNSW 鎼滅储鍦烘櫙涓紝閭诲眳鍒楄〃浼氳鍙嶅璁块棶锛?
    /// 棰勮绠楀墠缂€鍜屽彲灏?get() 浠?O(n) 闄嶄负 O(1)
    pub fn build_prefix_sum(&self) -> Option<PrefixSumIndex> {
        if self.len == 0 || self.bits_per_id == 0 {
            return None;
        }

        let deltas = bitunpack(&self.packed, self.bits_per_id, self.len as usize);
        let mut prefix_sums = Vec::with_capacity(self.len as usize);
        let mut sum = 0u64;
        for delta in &deltas {
            sum += delta;
            prefix_sums.push(sum);
        }

        Some(PrefixSumIndex {
            base: self.base,
            prefix_sums,
        })
    }
}

/// 鍓嶇紑鍜岀储寮曪細鍔犻€熷帇缂?ID 鍒楄〃鐨勯殢鏈鸿闂?
#[derive(Debug, Clone)]
pub struct PrefixSumIndex {
    base: u64,
    prefix_sums: Vec<u64>,
}

impl PrefixSumIndex {
    /// O(1) 闅忔満璁块棶绗?index 涓?ID
    pub fn get(&self, index: usize) -> u64 {
        self.prefix_sums
            .get(index)
            .map(|&ps| self.base + ps)
            .unwrap_or(0)
    }

    /// 杩斿洖鍏冪礌鏁伴噺
    pub fn len(&self) -> usize {
        self.prefix_sums.len()
    }
}

/// 鍘嬬缉 ID 鍒楄〃鐨勮凯浠ｅ櫒
pub struct CompressedIdIter<'a> {
    list: &'a CompressedIdList,
    pos: usize,
    current: u64,
}

impl Iterator for CompressedIdIter<'_> {
    type Item = u64;

    fn next(&mut self) -> Option<Self::Item> {
        if self.pos >= self.list.len as usize {
            return None;
        }
        if self.list.bits_per_id > 0 && self.pos > 0 {
            let delta = bitunpack_one(&self.list.packed, self.list.bits_per_id, self.pos);
            self.current += delta;
        }
        let val = self.current;
        self.pos += 1;
        Some(val)
    }
}
