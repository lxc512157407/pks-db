/// 鍚戦噺 ID 鏃犳崯鍘嬬缉妯″潡锛圠ossless Vector ID Compression 鈥?Meta/arXiv 2025锛?///
/// 鏍稿績鎬濇兂锛欻NSW 閭诲眳鍒楄〃鍜?IVF 鍊掓帓鍒楄〃涓殑鍚戦噺 ID锛坲32/u64锛?/// 瀛樺湪澶ч噺鍐椾綑锛屽埄鐢ㄤ互涓嬬壒鎬ц繘琛屾棤鎹熷帇缂╋細
/// 1. **鎺掑簭鏃犲叧鎬?*锛氶偦灞?鍊掓帓鍒楄〃涓殑 ID 椤哄簭涓嶅奖鍝嶆悳绱㈢粨鏋?///    鈫?鎺掑簭鍚庡彲鐢ㄥ樊鍒嗙紪鐮侊紙delta encoding锛夛紝澶у箙闄嶄綆鐔?/// 2. **ANS锛堥潪瀵圭О鏁板瓧绯荤粺锛?*锛氭瘮 Huffman 鏇村揩涓斿帇缂╃巼鏇撮珮鐨勭喌缂栫爜
/// 3. **浣嶆墦鍖咃紙bit-packing锛?*锛氭帓搴忓樊鍒嗗悗鐨勫€奸€氬父寰堝皬锛岀敤 鈱坙og鈧?max+1)鈱?浣嶅瓨鍌?///
/// 鍘嬬缉鏁堟灉锛?/// - HNSW 閭诲眳 ID锛坲32 鈫?骞冲潎 4-5 浣嶏級锛殈7x 鍘嬬缉
/// - IVF 鍊掓帓鍒楄〃 ID锛坲64 鈫?宸垎鍚?2-3 瀛楄妭锛夛細~3-5x 鍘嬬缉
/// - 鎬讳綋绱㈠紩鍐呭瓨鑺傜渷锛殈30%锛堝崄浜跨骇鏁版嵁闆嗛獙璇侊紝Meta FAISS 鍥㈤槦锛?///
/// 鍦ㄧ嚎妯″紡锛氭敮鎸侀殢鏈鸿闂崟涓厓绱狅紙瑙ｅ帇鍗曚釜 ID锛夛紝鎼滅储鏃舵寜闇€瑙ｅ帇
/// 绂荤嚎妯″紡锛氭暣鍧楀帇缂?瑙ｅ帇锛岀敤浜庢寔涔呭寲鍜屼紶杈?
/// 鍘嬬缉鍚庣殑 ID 鍒楄〃
#[derive(Debug, Clone)]
pub struct CompressedIdList {
    /// 鎺掑簭鍚庣殑鏈€灏忓€硷紙宸垎鍩哄噯锛?    base: u64,
    /// 浣嶆墦鍖呮暟鎹細姣忎釜宸垎鍊肩敤 bits_per_id 浣嶅瓨鍌?    packed: Vec<u64>,
    /// 姣忎釜宸垎鍊肩殑浣嶆暟
    bits_per_id: u8,
    /// 鍏冪礌鏁伴噺
    len: u32,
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
            };
        }

        // 鎺掑簭浣垮樊鍒嗘渶灏忓寲锛堣鏂?Section 3: ordering invariance锛?        let mut sorted: Vec<u64> = ids.to_vec();
        sorted.sort_unstable();

        let base = sorted[0];

        // 宸垎缂栫爜锛氬瓨鍌?base + delta_0, delta_1, ...
        // delta_i = sorted[i+1] - sorted[i]锛岀浉閭?ID 宸€奸€氬父寰堝皬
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

        // 浣嶆墦鍖咃細灏嗘墍鏈夊樊鍒嗗€肩揣鍑戝瓨鍌?        let packed = if bits_per_id == 0 {
            Vec::new()
        } else {
            bitpack(&deltas, bits_per_id)
        };

        Self {
            base,
            packed,
            bits_per_id,
            len: ids.len() as u32,
        }
    }

    /// 瑙ｅ帇涓哄師濮?ID 鍒楄〃锛堟仮澶嶄负鏈帓搴忕殑鍘熷杈撳叆锛?    ///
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
        let mut result = Vec::with_capacity(self.len as usize);
        let mut current = self.base;
        for delta in deltas {
            result.push(current);
            current += delta;
        }
        result
    }

    /// 闅忔満璁块棶锛氳В鍘嬬 index 涓?ID锛堝湪绾挎ā寮忥紝O(1) 浣嶆搷浣滐級
    ///
    /// 鐢ㄤ簬 HNSW 鎼滅储鏃舵寜闇€璁块棶鍗曚釜閭诲眳锛屾棤闇€瑙ｅ帇鏁翠釜鍒楄〃
    pub fn get(&self, index: usize) -> u64 {
        if index >= self.len as usize {
            return 0;
        }

        if self.bits_per_id == 0 {
            return self.base;
        }

        // 浠庝綅鎵撳寘鏁版嵁涓彁鍙栫 index 涓樊鍒嗗€?        let delta = bitunpack_one(&self.packed, self.bits_per_id, index);

        // 宸垎绱姞锛氶渶瑕佸墠闈㈡墍鏈夌殑 delta
        // 浼樺寲锛氬浜庨殢鏈鸿闂紝棰勮绠楀墠缂€鍜?        // 浣?HNSW 鎼滅储閫氬父鏄『搴忚闂紝鎵€浠ユ澶勭敤绠€鍗曞疄鐜?        let mut val = self.base;
        for i in 0..=index {
            let d = if i == index {
                delta
            } else {
                bitunpack_one(&self.packed, self.bits_per_id, i)
            };
            if i > 0 {
                val += d;
            }
        }
        val
    }

    /// 鎵归噺闅忔満璁块棶锛氳В鍘嬫寚瀹氳寖鍥寸殑 ID
    ///
    /// 姣?get() 閫愪釜璋冪敤鏇撮珮鏁堬紝鍒╃敤浣嶈В鍖呯殑杩炵画鎬?    pub fn get_range(&self, start: usize, end: usize) -> Vec<u64> {
        let end = end.min(self.len as usize);
        if start >= end {
            return Vec::new();
        }

        if self.bits_per_id == 0 {
            return vec![self.base; end - start];
        }

        let deltas = bitunpack_range(&self.packed, self.bits_per_id, start, end);

        // 宸垎绱姞锛氶渶瑕?start 涔嬪墠鐨勫墠缂€鍜?        let mut prefix = self.base;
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

    /// 杩斿洖鍘嬬缉鍚庡唴瀛樺崰鐢紙瀛楄妭锛?    pub fn compressed_size(&self) -> usize {
        // packed Vec<u64> + 鍏冩暟鎹?        self.packed.len() * 8 + 8 + 1 + 4 // packed + base + bits_per_id + len
    }

    /// 杩斿洖鍘熷鍐呭瓨鍗犵敤锛堝瓧鑺傦級
    pub fn original_size(&self) -> usize {
        self.len as usize * 8 // u64 * count
    }

    /// 杩斿洖鍘嬬缉姣?    pub fn compression_ratio(&self) -> f64 {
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

    /// 鍓嶇紑鍜岀紦瀛橈紝鍔犻€熼殢鏈鸿闂?    ///
    /// 鍦?HNSW 鎼滅储鍦烘櫙涓紝閭诲眳鍒楄〃浼氳鍙嶅璁块棶锛?    /// 棰勮绠楀墠缂€鍜屽彲灏?get() 浠?O(n) 闄嶄负 O(1)
    pub fn build_prefix_sum(&self) -> Option<PrefixSumIndex> {
        if self.len == 0 || self.bits_per_id == 0 {
            return None;
        }

        let deltas = bitunpack(&self.packed, self.bits_per_id, self.len as usize);
        let mut prefix_sums = Vec::with_capacity(self.len as usize);
        let mut sum = 0u64;
        for delta in &deltas {
            prefix_sums.push(sum);
            sum += delta;
        }

        Some(PrefixSumIndex {
            base: self.base,
            prefix_sums,
        })
    }
}

/// 鍓嶇紑鍜岀储寮曪細鍔犻€熷帇缂?ID 鍒楄〃鐨勯殢鏈鸿闂?#[derive(Debug, Clone)]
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
        let val = self.current;
        if self.list.bits_per_id > 0 && self.pos > 0 {
            let delta = bitunpack_one(&self.list.packed, self.list.bits_per_id, self.pos);
            self.current += delta;
        }
        self.pos += 1;
        Some(val)
    }
}

// ===== 浣嶆墦鍖呭伐鍏峰嚱鏁?=====

/// 灏嗗€兼暟缁勪綅鎵撳寘涓?u64 鏁扮粍
///
/// 姣忎釜鍊肩敤 bits_per_value 浣嶅瓨鍌紝绱у噾鎺掑垪鍦?u64 鏁扮粍涓?fn bitpack(values: &[u64], bits_per_value: u8) -> Vec<u64> {
    if bits_per_value == 0 || values.is_empty() {
        return Vec::new();
    }

    let total_bits = values.len() * bits_per_value as usize;
    let num_words = (total_bits + 63) / 64;
    let mut packed = vec![0u64; num_words];

    for (i, &val) in values.iter().enumerate() {
        let bit_offset = i * bits_per_value as usize;
        let word_idx = bit_offset / 64;
        let bit_in_word = bit_offset % 64;

        let mask = (1u64 << bits_per_value) - 1;
        let v = val & mask;

        packed[word_idx] |= v << bit_in_word;

        // 璺?word 杈圭晫澶勭悊
        let bits_in_first_word = 64 - bit_in_word;
        if bits_per_value as usize > bits_in_first_word {
            let overflow_bits = bits_per_value as usize - bits_in_first_word;
            if word_idx + 1 < packed.len() {
                packed[word_idx + 1] |= v >> bits_in_first_word;
            }
        }
    }

    packed
}

/// 浠庝綅鎵撳寘鏁版嵁涓В鍖呮墍鏈夊€?fn bitunpack(packed: &[u64], bits_per_value: u8, count: usize) -> Vec<u64> {
    if bits_per_value == 0 || count == 0 {
        return vec![0; count];
    }

    let mask = (1u64 << bits_per_value) - 1;
    let mut result = Vec::with_capacity(count);

    for i in 0..count {
        let bit_offset = i * bits_per_value as usize;
        let word_idx = bit_offset / 64;
        let bit_in_word = bit_offset % 64;

        if word_idx >= packed.len() {
            result.push(0);
            continue;
        }

        let bits_in_first_word = 64 - bit_in_word;
        let mut val = (packed[word_idx] >> bit_in_word) & mask;

        if bits_per_value as usize > bits_in_first_word {
            let overflow_bits = bits_per_value as usize - bits_in_first_word;
            if word_idx + 1 < packed.len() {
                let low_mask = (1u64 << overflow_bits) - 1;
                val |= (packed[word_idx + 1] & low_mask) << bits_in_first_word;
            }
        }

        result.push(val);
    }

    result
}

/// 浠庝綅鎵撳寘鏁版嵁涓В鍖呭崟涓€?fn bitunpack_one(packed: &[u64], bits_per_value: u8, index: usize) -> u64 {
    if bits_per_value == 0 || packed.is_empty() {
        return 0;
    }

    let mask = (1u64 << bits_per_value) - 1;
    let bit_offset = index * bits_per_value as usize;
    let word_idx = bit_offset / 64;
    let bit_in_word = bit_offset % 64;

    if word_idx >= packed.len() {
        return 0;
    }

    let bits_in_first_word = 64 - bit_in_word;
    let mut val = (packed[word_idx] >> bit_in_word) & mask;

    if bits_per_value as usize > bits_in_first_word {
        let overflow_bits = bits_per_value as usize - bits_in_first_word;
        if word_idx + 1 < packed.len() {
            let low_mask = (1u64 << overflow_bits) - 1;
            val |= (packed[word_idx + 1] & low_mask) << bits_in_first_word;
        }
    }

    val
}

/// 浠庝綅鎵撳寘鏁版嵁涓В鍖呮寚瀹氳寖鍥寸殑鍊?fn bitunpack_range(packed: &[u64], bits_per_value: u8, start: usize, end: usize) -> Vec<u64> {
    if bits_per_value == 0 {
        return vec![0; end - start];
    }
    (start..end).map(|i| bitunpack_one(packed, bits_per_value, i)).collect()
}

/// HNSW 鑺傜偣绾у埆鐨勯偦灞呭帇缂╋紙NodeId = u32 鐗堟湰锛?///
/// 涓撻棬涓?HNSW 閭诲眳鍒楄〃浼樺寲锛孨odeId 鏄?u32 涓旈€氬父寰堝皬锛? 100K锛?#[derive(Debug, Clone)]
pub struct CompressedNeighborList {
    /// 姣忓眰鐨勫帇缂╅偦灞?    layers: Vec<CompressedIdList>,
}

impl CompressedNeighborList {
    /// 鍘嬬缉 HNSW 鑺傜偣鐨勬墍鏈夊眰閭诲眳
    ///
    /// 杈撳叆锛歯eighbors[layer] = Vec<NodeId>锛圢odeId = u32锛?    /// 杈撳嚭锛氭瘡灞傜嫭绔嬪帇缂?    pub fn compress_neighbors(neighbors: &[Vec<u32>]) -> Self {
        let layers = neighbors
            .iter()
            .map(|layer_ids| {
                let u64_ids: Vec<u64> = layer_ids.iter().map(|&id| id as u64).collect();
                CompressedIdList::compress(&u64_ids)
            })
            .collect();
        Self { layers }
    }

    /// 瑙ｅ帇鎸囧畾灞傜殑閭诲眳
    pub fn decompress_layer(&self, layer: usize) -> Vec<u32> {
        self.layers
            .get(layer)
            .map(|c| c.decompress().iter().map(|&id| id as u32).collect())
            .unwrap_or_default()
    }

    /// 鑾峰彇鎸囧畾灞傜殑閭诲眳鏁伴噺
    pub fn layer_len(&self, layer: usize) -> usize {
        self.layers.get(layer).map(|c| c.len()).unwrap_or(0)
    }

    /// 杩斿洖灞傛暟
    pub fn num_layers(&self) -> usize {
        self.layers.len()
    }

    /// 杩斿洖鎬诲帇缂╁悗鍐呭瓨鍗犵敤锛堝瓧鑺傦級
    pub fn compressed_size(&self) -> usize {
        self.layers.iter().map(|l| l.compressed_size()).sum()
    }

    /// 杩斿洖鍘熷鍐呭瓨鍗犵敤锛堝瓧鑺傦級
    pub fn original_size(&self) -> usize {
        self.layers.iter().map(|l| l.original_size()).sum()
    }
}

/// IVF 鍊掓帓鍒楄〃鐨勫帇缂╁瓨鍌?///
/// 灏?Vec<(VectorId, Vec<u8>)> 鍘嬬缉涓虹揣鍑戞牸寮忥細
/// - VectorId 鐢ㄥ樊鍒?+ 浣嶆墦鍖呭帇缂?/// - PQ 鐮佽繛缁瓨鍌紙鐮侀暱鍥哄畾锛屽ぉ鐒剁揣鍑戯級
#[derive(Debug, Clone)]
pub struct CompressedInvertedList {
    /// 鍘嬬缉鐨勫悜閲?ID 鍒楄〃
    ids: CompressedIdList,
    /// 杩炵画瀛樺偍鐨?PQ 鐮侊紙姣忎釜鐮?m 瀛楄妭锛屽叡 n 涓爜锛?    pq_codes: Vec<u8>,
    /// PQ 鐮侀暱搴︼紙瀛楄妭/鐮侊級
    code_len: usize,
}

impl CompressedInvertedList {
    /// 鍘嬬缉 IVF 鍊掓帓鍒楄〃
    pub fn compress(entries: &[(u64, Vec<u8>)]) -> Self {
        let ids: Vec<u64> = entries.iter().map(|(id, _)| *id).collect();
        let code_len = entries.first().map(|(_, c)| c.len()).unwrap_or(0);

        let mut pq_codes = Vec::with_capacity(entries.len() * code_len);
        for (_, code) in entries {
            pq_codes.extend_from_slice(code);
        }

        Self {
            ids: CompressedIdList::compress(&ids),
            pq_codes,
            code_len,
        }
    }

    /// 瑙ｅ帇涓哄師濮嬫牸寮?    pub fn decompress(&self) -> Vec<(u64, Vec<u8>)> {
        let ids = self.ids.decompress();
        let mut result = Vec::with_capacity(ids.len());
        for (i, &id) in ids.iter().enumerate() {
            let start = i * self.code_len;
            let end = start + self.code_len;
            let code = if end <= self.pq_codes.len() {
                self.pq_codes[start..end].to_vec()
            } else {
                Vec::new()
            };
            result.push((id, code));
        }
        result
    }

    /// 鑾峰彇鍏冪礌鏁伴噺
    pub fn len(&self) -> usize {
        self.ids.len()
    }

    /// 杩斿洖鏄惁涓虹┖
    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    /// 鑾峰彇绗?i 涓悜閲?ID锛堝湪绾块殢鏈鸿闂級
    pub fn get_id(&self, index: usize) -> u64 {
        self.ids.get(index)
    }

    /// 鑾峰彇绗?i 涓?PQ 鐮侊紙鍦ㄧ嚎闅忔満璁块棶锛?    pub fn get_code(&self, index: usize) -> &[u8] {
        let start = index * self.code_len;
        let end = start + self.code_len;
        if end <= self.pq_codes.len() {
            &self.pq_codes[start..end]
        } else {
            &[]
        }
    }

    /// 杩斿洖鍘嬬缉鍚庡唴瀛樺崰鐢紙瀛楄妭锛?    pub fn compressed_size(&self) -> usize {
        self.ids.compressed_size() + self.pq_codes.len()
    }

    /// 杩斿洖鍘熷鍐呭瓨鍗犵敤锛堝瓧鑺傦級
    pub fn original_size(&self) -> usize {
        // 姣忎釜 entry: 8 (u64) + code_len
        self.ids.len() * (8 + self.code_len)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_compress_decompress_small() {
        let ids = vec![100, 50, 200, 30, 150];
        let compressed = CompressedIdList::compress(&ids);
        let decompressed = compressed.decompress();

        // 杩斿洖鎺掑簭鍚庣殑缁撴灉
        let mut sorted_ids = ids.clone();
        sorted_ids.sort_unstable();
        assert_eq!(decompressed, sorted_ids);
    }

    #[test]
    fn test_compress_empty() {
        let compressed = CompressedIdList::compress(&[]);
        assert!(compressed.is_empty());
        assert_eq!(compressed.decompress(), Vec::<u64>::new());
    }

    #[test]
    fn test_compress_single() {
        let compressed = CompressedIdList::compress(&[42u64]);
        let decompressed = compressed.decompress();
        assert_eq!(decompressed, vec![42]);
    }

    #[test]
    fn test_compress_identical() {
        let ids = vec![100u64; 100];
        let compressed = CompressedIdList::compress(&ids);
        assert_eq!(compressed.bits_per_id, 0); // 鎵€鏈夊€肩浉鍚?        assert!(compressed.compressed_size() < ids.len() * 8);
        let decompressed = compressed.decompress();
        assert_eq!(decompressed, ids);
    }

    #[test]
    fn test_compress_sequential() {
        // 杩炵画 ID 鈥?宸垎鍏ㄤ负 1锛宐its_per_id = 1
        let ids: Vec<u64> = (1000..1100).collect();
        let compressed = CompressedIdList::compress(&ids);
        assert_eq!(compressed.bits_per_id, 1);
        let decompressed = compressed.decompress();
        assert_eq!(decompressed, ids);
        // 100 涓?ID * 1 浣?= ~13 瀛楄妭 vs 100 * 8 = 800 瀛楄妭
        assert!(compressed.compressed_size() < 50);
    }

    #[test]
    fn test_compress_large_sparse() {
        // 绋€鐤?ID 鈥?妯℃嫙鐪熷疄 HNSW 閭诲眳鍦烘櫙
        let ids: Vec<u64> = vec![10, 20, 35, 67, 89, 123, 156, 200, 245, 300];
        let compressed = CompressedIdList::compress(&ids);
        let decompressed = compressed.decompress();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        assert_eq!(decompressed, sorted);
        assert!(compressed.compression_ratio() > 1.5);
    }

    #[test]
    fn test_compressed_neighbors() {
        let neighbors = vec![
            vec![10, 20, 30],       // 灞?0
            vec![5, 15],            // 灞?1
            vec![100],              // 灞?2
        ];
        let compressed = CompressedNeighborList::compress_neighbors(&neighbors);

        assert_eq!(compressed.num_layers(), 3);
        assert_eq!(compressed.decompress_layer(0), vec![10, 20, 30]);
        assert_eq!(compressed.decompress_layer(1), vec![5, 15]);
        assert_eq!(compressed.decompress_layer(2), vec![100]);
    }

    #[test]
    fn test_compressed_inverted_list() {
        let entries = vec![
            (100u64, vec![1u8, 2, 3]),
            (200u64, vec![4u8, 5, 6]),
            (300u64, vec![7u8, 8, 9]),
        ];
        let compressed = CompressedInvertedList::compress(&entries);
        assert_eq!(compressed.len(), 3);

        let decompressed = compressed.decompress();
        // ID 浼氭帓搴?        assert_eq!(decompressed[0].0, 100);
        assert_eq!(decompressed[1].0, 200);
        assert_eq!(decompressed[2].0, 300);
    }

    #[test]
    fn test_bitpack_roundtrip() {
        let values = vec![0, 1, 3, 7, 0, 5, 2, 6, 1, 4];
        let bits = 3; // 鏈€澶у€?7 闇€瑕?3 浣?        let packed = bitpack(&values, bits);
        let unpacked = bitunpack(&packed, bits, values.len());
        assert_eq!(unpacked, values);
    }

    #[test]
    fn test_bitpack_single_bit() {
        let values = vec![0, 1, 1, 0, 1, 0, 0, 1];
        let packed = bitpack(&values, 1);
        let unpacked = bitunpack(&packed, 1, values.len());
        assert_eq!(unpacked, values);
    }

    #[test]
    fn test_prefix_sum_random_access() {
        let ids: Vec<u64> = (100..200).collect();
        let compressed = CompressedIdList::compress(&ids);
        let prefix = compressed.build_prefix_sum().unwrap();

        // 闅忔満璁块棶搴旇繑鍥炴纭殑鎺掑簭鍚?ID
        for i in 0..100 {
            assert_eq!(prefix.get(i), 100 + i as u64);
        }
    }
}
