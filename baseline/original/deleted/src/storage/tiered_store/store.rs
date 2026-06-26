/// 鍒嗗眰瀛樺偍绠＄悊鍣?///
/// 绠＄悊 PaxBlock 鐨勪笁灞傜敓鍛藉懆鏈燂細
///   - 鍐欏叆鏃剁洿鎺ヨ繘 Hot
///   - Hot 瓒呴绠楁椂锛孡RU 鍧楅檷绾у埌 Warm锛圠Z4 鍘嬬缉锛?///   - Warm 瓒呴绠楁椂锛孡RU 鍧楁窐姹帮紙閲婃斁鍐呭瓨锛屾暟鎹粛鍦ㄧ鐩?.pax 鏂囦欢涓級
///   - 璁块棶 Warm 鍧楁椂锛岃В鍘嬫檵鍗囧埌 Hot
use super::config::{TieredConfig, TieredStats, Tier};
use super::warm_block::WarmBlock;
use crate::storage::columnar_store::ColumnBlock;
use std::collections::{HashMap, VecDeque};

/// 鍒嗗眰瀛樺偍绠＄悊鍣?pub struct TieredStore {
    /// 閰嶇疆
    pub(crate) config: TieredConfig,
    /// Hot 灞傦細block_idx 鈫?鍐呭瓨澶у皬
    pub(crate) hot_blocks: HashMap<usize, usize>,
    /// Hot 灞?LRU 闃熷垪锛堟渶鑰佺殑鍦ㄥ墠锛?    pub(crate) hot_lru: VecDeque<usize>,
    /// Hot 灞傛€诲唴瀛?    pub(crate) hot_memory: usize,
    /// Warm 灞傦細block_idx 鈫?WarmBlock
    pub(crate) warm_blocks: HashMap<usize, WarmBlock>,
    /// Warm 灞?LRU 闃熷垪
    pub(crate) warm_lru: VecDeque<usize>,
    /// Warm 灞傛€诲唴瀛?    pub(crate) warm_memory: usize,
    /// Cold 灞傚潡绱㈠紩闆嗗悎
    pub(crate) cold_blocks: Vec<usize>,
    /// 缁熻
    pub(crate) stats: TieredStats,
}

impl TieredStore {
    pub fn new(config: TieredConfig) -> Self {
        TieredStore {
            config,
            hot_blocks: HashMap::new(),
            hot_lru: VecDeque::new(),
            hot_memory: 0,
            warm_blocks: HashMap::new(),
            warm_lru: VecDeque::new(),
            warm_memory: 0,
            cold_blocks: Vec::new(),
            stats: TieredStats::default(),
        }
    }

    /// 浣跨敤榛樿閰嶇疆鍒涘缓
    pub fn with_default() -> Self {
        Self::new(TieredConfig::default())
    }

    // ----------------------------------------------------------------
    // Hot 灞傛搷浣?    // ----------------------------------------------------------------

    /// 娉ㄥ唽涓€涓潡鍒?Hot 灞傦紙鍐欏叆鍚庤皟鐢級
    pub fn register_hot(&mut self, block_idx: usize, size: usize) {
        if self.hot_blocks.contains_key(&block_idx) {
            return; // 宸插瓨鍦?        }
        self.hot_blocks.insert(block_idx, size);
        self.hot_lru.push_back(block_idx);
        self.hot_memory += size;
    }

    /// 瑙︽懜涓€涓?Hot 鍧楋紙璁块棶鏃惰皟鐢紝鎻愬崌鍒?LRU 灏鹃儴锛?    pub fn touch_hot(&mut self, block_idx: usize) {
        if let Some(pos) = self.hot_lru.iter().position(|&x| x == block_idx) {
            self.hot_lru.remove(pos);
            self.hot_lru.push_back(block_idx);
        }
    }

    /// 鑾峰彇鍧楁墍鍦ㄧ殑灞?    pub fn tier_of(&self, block_idx: usize) -> Tier {
        if self.hot_blocks.contains_key(&block_idx) {
            Tier::Hot
        } else if self.warm_blocks.contains_key(&block_idx) {
            Tier::Warm
        } else {
            Tier::Cold
        }
    }

    /// Hot 灞傛槸鍚﹁秴棰勭畻
    pub fn hot_over_budget(&self) -> bool {
        self.hot_memory > self.config.hot_budget
    }

    /// Warm 灞傛槸鍚﹁秴棰勭畻
    pub fn warm_over_budget(&self) -> bool {
        self.warm_memory > self.config.warm_budget
    }

    // ----------------------------------------------------------------
    // 闄嶇骇: Hot 鈫?Warm
    // ----------------------------------------------------------------

    /// 闄嶇骇涓€涓?Hot 鍧楀埌 Warm锛堜粎绨胯锛屼笉鍚帇缂╋級
    ///
    /// 杩斿洖琚檷绾х殑 block_idx锛岃皟鐢ㄦ柟闇€瑕佸湪澶栭儴鎻愪緵鍒楁暟鎹苟鍒涘缓 WarmBlock
    pub fn demote_one(&mut self) -> Option<usize> {
        let block_idx = self.hot_lru.pop_front()?;
        let size = self.hot_blocks.remove(&block_idx)?;
        self.hot_memory -= size;
        Some(block_idx)
    }

    /// 灏?Hot 鍧楅檷绾у埌 Warm锛堝甫鍒楁暟鎹帇缂╋級
    ///
    /// 璋冪敤鏂规彁渚涘潡鐨勬暟鎹紝TieredStore 璐熻矗鍘嬬缉鍜屽瓨鍌?    pub fn demote_block(
        &mut self,
        block_idx: usize,
        keys: Vec<i64>,
        deleted: Vec<bool>,
        row_count: usize,
        columns: &[ColumnBlock],
    ) {
        let warm = WarmBlock::from_columns(
            block_idx, keys, deleted, row_count, columns,
            &self.config.compress_config,
        );
        let warm_size = warm.memory_usage();
        self.stats.memory_saved += warm.original_size.saturating_sub(warm_size);
        self.remove_from_hot(block_idx);
        self.add_to_warm(block_idx, warm, warm_size);
        self.stats.demotions += 1;
    }

    /// 浠?Hot 灞傜翱璁颁腑绉婚櫎鎸囧畾鍧?    fn remove_from_hot(&mut self, block_idx: usize) {
        if let Some(size) = self.hot_blocks.remove(&block_idx) {
            self.hot_memory -= size;
            if let Some(pos) = self.hot_lru.iter().position(|&x| x == block_idx) {
                self.hot_lru.remove(pos);
            }
        }
    }

    /// 灏?WarmBlock 鍔犲叆 Warm 灞傜翱璁?    fn add_to_warm(&mut self, block_idx: usize, warm: WarmBlock, warm_size: usize) {
        self.warm_blocks.insert(block_idx, warm);
        self.warm_lru.push_back(block_idx);
        self.warm_memory += warm_size;
    }

    // ----------------------------------------------------------------
    // 娣樻卑: Warm 鈫?Cold
    // ----------------------------------------------------------------

    /// 娣樻卑涓€涓?Warm 鍧楀埌 Cold
    ///
    /// 杩斿洖琚窐姹扮殑 WarmBlock锛堣皟鐢ㄦ柟鍙€夊啓纾佺洏锛?    pub fn evict_one(&mut self) -> Option<WarmBlock> {
        let block_idx = self.warm_lru.pop_front()?;
        let warm = self.warm_blocks.remove(&block_idx)?;
        self.warm_memory -= warm.memory_usage();
        self.cold_blocks.push(block_idx);
        self.stats.evictions += 1;
        Some(warm)
    }

    // ----------------------------------------------------------------
    // 鏅嬪崌: Warm 鈫?Hot
    // ----------------------------------------------------------------

    /// 鏅嬪崌涓€涓?Warm 鍧楀埌 Hot
    ///
    /// 杩斿洖瑙ｅ帇鍚庣殑鍒楁暟鎹拰鍧楃殑鍏冧俊鎭?    pub fn promote_block(&mut self, block_idx: usize) -> Option<(
        Vec<ColumnBlock>,
        Vec<i64>,
        Vec<bool>,
        usize, // row_count
    )> {
        let warm = self.warm_blocks.remove(&block_idx)?;
        self.warm_memory -= warm.memory_usage();
        self.remove_from_warm_lru(block_idx);

        let keys = warm.keys.clone();
        let deleted = warm.deleted.clone();
        let row_count = warm.row_count;
        let estimated_size = warm.original_size;

        // 瑙ｅ帇
        let columns = warm.decompress().ok()?;

        // 鍔犲叆 Hot 灞?        self.hot_blocks.insert(block_idx, estimated_size);
        self.hot_lru.push_back(block_idx);
        self.hot_memory += estimated_size;
        self.stats.promotions += 1;

        Some((columns, keys, deleted, row_count))
    }

    /// 浠?Warm LRU 闃熷垪涓Щ闄ゆ寚瀹氬潡
    fn remove_from_warm_lru(&mut self, block_idx: usize) {
        if let Some(pos) = self.warm_lru.iter().position(|&x| x == block_idx) {
            self.warm_lru.remove(pos);
        }
    }

    // ----------------------------------------------------------------
    // 鑷姩鏁寸悊锛堝畾鏈熻皟鐢級
    // ----------------------------------------------------------------

    /// 杩斿洖闇€瑕侀檷绾х殑 Hot 鍧楃储寮曞垪琛?    ///
    /// 璁＄畻 Hot 灞傝秴鍑洪绠楃殑閮ㄥ垎锛屼粠 LRU 澶撮儴寮€濮嬮€夋嫨闇€瑕侀檷绾х殑鍧?    pub fn needs_demotion(&self) -> Vec<usize> {
        if !self.hot_over_budget() {
            return Vec::new();
        }
        let excess = self.hot_memory.saturating_sub(self.config.hot_budget);
        let mut to_demote = Vec::new();
        let mut freed = 0usize;

        for &idx in &self.hot_lru {
            if let Some(&size) = self.hot_blocks.get(&idx) {
                to_demote.push(idx);
                freed += size;
                if freed >= excess {
                    break;
                }
            }
        }
        to_demote
    }

    /// 娣樻卑 Warm 灞傝秴棰勭畻鐨勫潡锛岃繑鍥炶娣樻卑鐨?WarmBlock 鍒楄〃
    pub fn evict_over_budget(&mut self) -> Vec<WarmBlock> {
        if !self.warm_over_budget() {
            return Vec::new();
        }
        let excess = self.warm_memory.saturating_sub(self.config.warm_budget);
        let mut evicted = Vec::new();
        let mut freed = 0usize;

        while freed < excess {
            match self.evict_one() {
                Some(warm) => {
                    freed += warm.memory_usage();
                    evicted.push(warm);
                }
                None => break,
            }
        }
        evicted
    }

    // ----------------------------------------------------------------
    // 缁熻涓庣淮鎶?    // ----------------------------------------------------------------

    /// 鑾峰彇缁熻淇℃伅
    pub fn stats(&self) -> TieredStats {
        TieredStats {
            hot_blocks: self.hot_blocks.len(),
            warm_blocks: self.warm_blocks.len(),
            cold_blocks: self.cold_blocks.len(),
            hot_memory: self.hot_memory,
            warm_memory: self.warm_memory,
            demotions: self.stats.demotions,
            promotions: self.stats.promotions,
            evictions: self.stats.evictions,
            memory_saved: self.stats.memory_saved,
        }
    }

    /// 鏍煎紡鍖栫粺璁′负鍙瀛楃涓?    pub fn stats_summary(&self) -> String {
        let s = self.stats();
        format!(
            "TieredStore: Hot({} blocks, {:.1}MB) | Warm({} blocks, {:.1}MB) | Cold({} blocks) | Demotions:{} Promotions:{} Evictions:{} | Saved:{:.1}MB",
            s.hot_blocks,
            s.hot_memory as f64 / (1024.0 * 1024.0),
            s.warm_blocks,
            s.warm_memory as f64 / (1024.0 * 1024.0),
            s.cold_blocks,
            s.demotions,
            s.promotions,
            s.evictions,
            s.memory_saved as f64 / (1024.0 * 1024.0),
        )
    }

    /// 閲嶇疆缁熻锛堜笉鍒犻櫎鏁版嵁锛?    pub fn reset_stats(&mut self) {
        self.stats = TieredStats::default();
    }

    /// 绉婚櫎涓€涓潡锛堜粠浠讳綍灞傦級
    pub fn remove_block(&mut self, block_idx: usize) {
        if let Some(size) = self.hot_blocks.remove(&block_idx) {
            self.hot_memory -= size;
            if let Some(pos) = self.hot_lru.iter().position(|&x| x == block_idx) {
                self.hot_lru.remove(pos);
            }
        }
        if let Some(warm) = self.warm_blocks.remove(&block_idx) {
            self.warm_memory -= warm.memory_usage();
            self.remove_from_warm_lru(block_idx);
        }
        self.cold_blocks.retain(|&x| x != block_idx);
    }
}
