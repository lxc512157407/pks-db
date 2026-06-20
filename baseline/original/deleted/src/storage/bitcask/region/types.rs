use crate::storage::learned_index_pla::{
    HireIndex, LippIndex, PiecewiseLinearIndex, SelfDesigningIndex, WaldenIndex,
};
/// Region 绫诲瀷瀹氫箟锛歓one Map銆佹帓搴忕储寮曘€佸厓鏁版嵁
use std::collections::HashMap;
use std::sync::RwLock;

/// 鍗曚釜鏁板€煎瓧娈电殑 Zone Map
#[derive(Debug, Clone, Default)]
pub struct FieldRange {
    pub min: Option<f64>,
    pub max: Option<f64>,
}

impl FieldRange {
    pub fn update(&mut self, value: f64) {
        if self.min.is_none_or(|min| value < min) {
            self.min = Some(value);
        }
        if self.max.is_none_or(|max| value > max) {
            self.max = Some(value);
        }
    }

    /// 鍒ゆ柇鏌ヨ鑼冨洿 [low, high] 鏄惁鍙兘涓庢湰 region 鏈変氦闆?    pub fn may_match(&self, low: f64, high: f64) -> bool {
        match (self.min, self.max) {
            (Some(rmin), Some(rmax)) => rmin <= high && rmax >= low,
            _ => true,
        }
    }
}

/// 鎵€鏈夊瓧娈电殑 Zone Map 闆嗗悎
#[derive(Debug, Clone, Default)]
pub struct FieldZoneMap {
    pub fields: HashMap<String, FieldRange>,
}

impl FieldZoneMap {
    pub fn update_from_value(&mut self, field: &str, value: &serde_json::Value) {
        if let Some(n) = value.as_f64() {
            self.fields.entry(field.to_string()).or_default().update(n);
        }
    }

    /// 鍒ゆ柇鎸囧畾瀛楁鐨勮寖鍥存潯浠舵槸鍚﹀彲鑳藉懡涓湰 region
    pub fn may_match_field(&self, field: &str, low: f64, high: f64) -> bool {
        self.fields
            .get(field)
            .map_or(true, |range| range.may_match(low, high))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegionState {
    Open,
    Sealed,
}

#[derive(Debug, Clone, Default)]
pub struct KeyZoneMap {
    pub min_key: Option<Vec<u8>>,
    pub max_key: Option<Vec<u8>>,
}

impl KeyZoneMap {
    pub(crate) fn update(&mut self, key: &[u8]) {
        if self.min_key.as_ref().is_none_or(|min| key < min.as_slice()) {
            self.min_key = Some(key.to_vec());
        }
        if self.max_key.as_ref().is_none_or(|max| key > max.as_slice()) {
            self.max_key = Some(key.to_vec());
        }
    }
}

/// 鎺掑簭绱㈠紩锛氭寜瀛楁鍊兼帓搴忕殑 (value, record_ptr) 鏁扮粍
///
/// 澧炲己鐗堬紙DobLIX VLDB 2025 + LIPP SIGMOD 2021 + WALDEN 2026锛夛細
/// - 灏忔暟鎹泦锛?1000锛夛細鐩存帴浜屽垎鏌ユ壘锛圠0锛?/// - 澶ф暟鎹泦锛?=1000锛夛細PLA 瀛︿範绱㈠紩鍔犻€燂紙L1锛? LIPP 绮剧‘鏄犲皠娑堥櫎 last-mile
/// - 宸ヤ綔璐熻浇鎰熺煡锛歐ALDEN 璁板綍璁块棶棰戠巼锛岀儹鐐?key 鏌ユ壘鏇村揩
/// - HIRE 娣峰悎绱㈠紩锛歅LA 棰勬祴 + 浜屽垎淇濆簳锛堣宸繃澶ц嚜鍔ㄩ檷绾э級
/// - Self-Designing锛氳嚜鍔ㄩ€夋嫨鏈€浼樼储寮曠被鍨嬶紙PLA/LIPP/绾挎€?浜屽垎锛?#[derive(Debug)]
pub struct SortedFieldIndex {
    pub entries: Vec<(f64, u64)>,
    /// PLA 瀛︿範绱㈠紩锛?=1000 鏉＄洰鏃惰嚜鍔ㄨ缁冿級
    pla_index: Option<PiecewiseLinearIndex>,
    /// LIPP 绮剧‘鏄犲皠锛?=1000 鏉＄洰鏃惰嚜鍔ㄨ缁冿級
    lipp_index: Option<LippIndex>,
    /// WALDEN 宸ヤ綔璐熻浇鎰熺煡绱㈠紩锛堟煡璇?1000 娆″悗鑷姩閲嶆帓搴忥級
    walden_index: Option<WaldenIndex>,
    /// HIRE 娣峰悎瀛︿範绱㈠紩锛圥LA + 浜屽垎淇濆簳锛孲IGMOD 2026锛?    hire_index: Option<RwLock<HireIndex>>,
    /// Self-Designing 鑷姩绱㈠紩閫夋嫨鍣紙SIGMOD 2026, NUS锛?    self_designing_index: Option<RwLock<SelfDesigningIndex>>,
    /// 鏄惁宸茶缁冨涔犵储寮?    learned_trained: bool,
}

impl Clone for SortedFieldIndex {
    fn clone(&self) -> Self {
        Self {
            entries: self.entries.clone(),
            pla_index: self.pla_index.clone(),
            lipp_index: self.lipp_index.clone(),
            walden_index: self.walden_index.clone(),
            hire_index: self
                .hire_index
                .as_ref()
                .map(|h| RwLock::new(h.read().unwrap().clone())),
            self_designing_index: self
                .self_designing_index
                .as_ref()
                .map(|s| RwLock::new(s.read().unwrap().clone())),
            learned_trained: self.learned_trained,
        }
    }
}

impl Default for SortedFieldIndex {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            pla_index: None,
            lipp_index: None,
            walden_index: None,
            hire_index: None,
            self_designing_index: None,
            learned_trained: false,
        }
    }
}

impl SortedFieldIndex {
    /// 鐢ㄧ粰瀹氱殑 entries 鍒涘缓绱㈠紩锛堢敤浜庢祴璇曪級
    pub fn from_entries(entries: Vec<(f64, u64)>) -> Self {
        Self {
            entries,
            pla_index: None,
            lipp_index: None,
            walden_index: None,
            hire_index: None,
            self_designing_index: None,
            learned_trained: false,
        }
    }

    /// 瑙﹀彂瀛︿範绱㈠紩璁粌锛堝湪灏佸嵃/compaction 鏃惰皟鐢級
    pub fn train_learned_index(&mut self) {
        if self.entries.len() < 1000 {
            return; // 灏忔暟鎹泦涓嶅€煎緱璁粌
        }

        let keys: Vec<f64> = self.entries.iter().map(|(v, _)| *v).collect();
        let positions: Vec<u64> = self.entries.iter().map(|(_, p)| *p).collect();

        // Self-Designing: 鑷姩閫夋嫨鏈€浼樼储寮曠被鍨?        let mut sdi = SelfDesigningIndex::new();
        sdi.auto_train(&keys, &positions);
        self.self_designing_index = Some(RwLock::new(sdi));

        // 璁粌 PLA锛堟渶澶ц宸?64锛?        let mut pla = PiecewiseLinearIndex::new(64);
        pla.train(&keys, &positions);
        self.pla_index = Some(pla);

        // 璁粌 LIPP
        let mut lipp = LippIndex::new(64);
        lipp.train(&keys, &positions);
        self.lipp_index = Some(lipp);

        // 璁粌 WALDEN锛堝伐浣滆礋杞芥劅鐭ワ紝鍒濆鏉冮噸鍧囩瓑锛?        let mut walden = WaldenIndex::new(64);
        walden.train(&keys, &positions);
        self.walden_index = Some(walden);

        // 璁粌 HIRE 娣峰悎绱㈠紩锛圥LA + 浜屽垎淇濆簳锛?        let mut hire = HireIndex::new(64);
        hire.train(&keys, &positions);
        self.hire_index = Some(RwLock::new(hire));

        self.learned_trained = true;
    }

    /// 鑼冨洿鏌ユ壘 [low, high)
    ///
    /// 浼樺寲璺緞锛?    /// - 鏈?HIRE 绱㈠紩锛欻IRE 娣峰悎鏌ヨ锛圥LA 棰勬祴 + 璇樊妫€娴?+ 浜屽垎淇濆簳锛?    /// - 鏈夊涔犵储寮曪細PLA 棰勬祴璧风偣浣嶇疆 鈫?灞€閮ㄦ悳绱紙鍑忓皯姣旇緝娆℃暟锛?    /// - 鏃犲涔犵储寮曪細鏍囧噯浜屽垎鏌ユ壘
    pub fn find_range(&self, low: f64, high: f64) -> Vec<u64> {
        if self.entries.is_empty() {
            return vec![];
        }

        // HIRE 娣峰悎璺緞锛歅LA 棰勬祴 + 璇樊妫€娴?+ 浜屽垎淇濆簳
        if let Some(ref hire) = self.hire_index {
            let keys_vec: Vec<f64> = self.entries.iter().map(|(v, _)| *v).collect();
            let (pred_start, used_learned) = hire.write().unwrap().lookup(low, &keys_vec);
            let (pred_end, _) = hire.write().unwrap().lookup(high, &keys_vec);

            if used_learned {
                // 瀛︿範绱㈠紩鍛戒腑锛屽湪棰勬祴浣嶇疆闄勮繎灞€閮ㄦ悳绱?                let search_range = if pred_end > pred_start {
                    pred_end - pred_start
                } else {
                    pred_start - pred_end
                };
                let search_range = search_range.max(64);
                let search_start = if pred_start > search_range / 2 {
                    pred_start - search_range / 2
                } else {
                    0
                };
                let search_end = std::cmp::min(search_start + search_range, self.entries.len());

                if search_start < search_end && search_end - search_start < self.entries.len() / 2 {
                    return self.entries[search_start..search_end]
                        .iter()
                        .filter(|(v, _)| *v >= low && *v < high)
                        .map(|(_, ptr)| *ptr)
                        .collect();
                }
            }
            // HIRE 闄嶇骇鍒颁簩鍒嗕繚搴曪紝缁х画璧颁笅闈㈢殑鏍囧噯璺緞
        }

        // PLA 鍔犻€熻矾寰勶細鐢ㄥ涔犵储寮曢娴嬭捣鐐逛綅缃?        if let Some(ref pla) = self.pla_index {
            let (pred_start, err_start) = pla.predict(low);
            let (pred_end, _err_end) = pla.predict(high);

            if err_start > 0 && pred_start > 0 {
                // 鍦ㄩ娴嬩綅缃檮杩戝眬閮ㄦ悳绱紙姣斿叏閲忎簩鍒嗘煡鎵惧揩锛?                let search_start = pred_start.saturating_sub(err_start as u64) as usize;
                let search_end = std::cmp::min(
                    (pred_end + err_start as u64 * 2) as usize,
                    self.entries.len(),
                );

                if search_start < search_end && search_end - search_start < self.entries.len() / 2 {
                    // 灞€閮ㄨ寖鍥磋冻澶熷皬锛屽€煎緱鐢ㄥ涔犵储寮曞姞閫?                    return self.entries[search_start..search_end]
                        .iter()
                        .filter(|(v, _)| *v >= low && *v < high)
                        .map(|(_, ptr)| *ptr)
                        .collect();
                }
            }
        }

        // 鍥為€€锛氭爣鍑嗕簩鍒嗘煡鎵?        let start = self.entries.partition_point(|(v, _)| *v < low);
        let end = self.entries.partition_point(|(v, _)| *v < high);
        self.entries[start..end]
            .iter()
            .map(|(_, ptr)| *ptr)
            .collect()
    }

    /// 绮剧‘鍊兼煡鎵撅紙LIPP/WALDEN/HIRE 浼樺寲璺緞锛?    ///
    /// 杩斿洖鍖归厤鐨?record_ptr 鍒楄〃
    pub fn find_exact(&mut self, value: f64) -> Vec<u64> {
        // WALDEN 璺緞锛堝伐浣滆礋杞芥劅鐭ワ紝鐑偣 key 鏌ユ壘鏇村揩锛?        if let Some(ref mut walden) = self.walden_index {
            let (pos, needs_search) = walden.lookup(value);
            if !needs_search && pos > 0 {
                let idx = pos as usize;
                if idx < self.entries.len() && (self.entries[idx].0 - value).abs() < 1e-10 {
                    // 姣?1000 娆℃煡璇㈠悗鑷姩閲嶆帓搴?                    if walden.total_lookups() % 1000 == 0 {
                        walden.reorder_by_workload();
                    }
                    return vec![self.entries[idx].1];
                }
            }
            // WALDEN 鏈簿纭懡涓紝鍥為€€鍒?LIPP
        }

        // LIPP 蹇€熻矾寰?        if let Some(ref mut lipp) = self.lipp_index {
            let (pos, needs_last_mile) = lipp.lookup(value);
            if !needs_last_mile && pos > 0 {
                // LIPP 绮剧‘鍛戒腑锛岀洿鎺ラ獙璇?                let idx = pos as usize;
                if idx < self.entries.len() && (self.entries[idx].0 - value).abs() < 1e-10 {
                    return vec![self.entries[idx].1];
                }
            }
        }

        // HIRE 娣峰悎璺緞锛歅LA 棰勬祴 + 璇樊妫€娴?+ 浜屽垎淇濆簳
        if let Some(ref hire) = self.hire_index {
            let keys: Vec<f64> = self.entries.iter().map(|(v, _)| *v).collect();
            let (pos, used_learned) = hire.write().unwrap().lookup(value, &keys);
            // 楠岃瘉 HIRE 棰勬祴浣嶇疆
            if pos < self.entries.len() && (self.entries[pos].0 - value).abs() < 1e-10 {
                return vec![self.entries[pos].1];
            }
            // HIRE 鏈懡涓垨闄嶇骇鍒颁簩鍒嗭紝浣嗗皾璇曠浉閭讳綅缃紙淇濆簳鏈哄埗锛?            if used_learned {
                let search_start = if pos > 16 { pos - 16 } else { 0 };
                let search_end = std::cmp::min(pos + 16, self.entries.len());
                for entry in &self.entries[search_start..search_end] {
                    if (entry.0 - value).abs() < 1e-10 {
                        return vec![entry.1];
                    }
                }
            }
            // HIRE 淇濆簳涔熷け璐ワ紝缁х画璧版爣鍑嗕簩鍒?        }

        // 鍥為€€锛氫簩鍒嗘煡鎵?        let idx = self.entries.partition_point(|(v, _)| *v < value);
        let mut result = Vec::new();
        let mut i = idx;
        while i < self.entries.len() && (self.entries[i].0 - value).abs() < 1e-10 {
            result.push(self.entries[i].1);
            i += 1;
        }
        result
    }
}

#[derive(Debug, Clone)]
pub struct RegionMeta {
    pub id: u16,
    pub state: RegionState,
    pub key_zone: KeyZoneMap,
    pub field_zone: FieldZoneMap,
    pub record_count: u64,
    pub file_size: u64,
    pub sorted_indexes: HashMap<String, SortedFieldIndex>,
}

impl RegionMeta {
    pub(crate) fn new(id: u16, state: RegionState, file_size: u64) -> Self {
        Self {
            id,
            state,
            key_zone: KeyZoneMap::default(),
            field_zone: FieldZoneMap::default(),
            record_count: 0,
            file_size,
            sorted_indexes: HashMap::new(),
        }
    }
}

/// 甯搁噺
const _OFFSET_BITS: u64 = 48;
pub const OFFSET_MASK: u64 = (1u64 << 48) - 1;
pub const DEFAULT_MAX_REGION_BYTES: u64 = 64 * 1024 * 1024;
