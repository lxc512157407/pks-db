/// v3.10 涓夊眰鍐呭瓨鍒嗗眰瀛樺偍 (Tiered Memory Store)
///
/// 鍒涙剰鏉ユ簮锛欳PU L1/L2/L3 缂撳瓨 + 鏁版嵁搴?Buffer Pool
///
/// 涓夊眰鏋舵瀯锛?///   Hot  (L1) 鈥?鍘熷 PaxBlock锛岄浂寤惰繜璁块棶
///   Warm (L2) 鈥?LZ4 鍘嬬缉鐨勫瓧鑺傦紝璁块棶闇€瑙ｅ帇锛垀4GB/s锛?///   Cold (L3) 鈥?纾佺洏 .pax 鏂囦欢锛岃闂渶 I/O
///
/// 娣樻卑绛栫暐锛?///   Hot 婊?鈫?LRU 闄嶇骇鍒?Warm锛圠Z4 鍘嬬缉锛?///   Warm 婊?鈫?LRU 娣樻卑鍒?Cold锛堝啓纾佺洏锛?///   Cold 鍧楄璁块棶 鈫?鎻愬崌鍒?Hot
///
/// 鏀剁泭锛?///   - 鍚屾牱鍐呭瓨棰勭畻涓嬶紝Warm 灞傚彲瀛?3-10x 鏇村鍧?///   - 鐑偣鏁版嵁姘歌繙鍦?Hot 灞傦紝鍐锋暟鎹嚜鍔ㄩ檷绾?///   - 閫傚悎宓屽叆寮忓満鏅紙鍐呭瓨绱у紶浣嗘暟鎹噺澶э級
use crate::storage::columnar_store::{ColumnBlock, ColumnValue};
use crate::storage::pax_compress::{self, CompressConfig, CompressedColumn};
use std::collections::{HashMap, VecDeque};
use std::io;
use std::time::Instant;

// ========================================================================
// 鍧楃殑浼扮畻澶у皬
// ========================================================================

/// 浼扮畻涓€涓?ColumnBlock 鐨勫唴瀛樺崰鐢紙瀛楄妭锛?fn estimate_column_size(col: &ColumnBlock) -> usize {
    let mut size = 0;
    for cv in &col.data {
        size += match cv {
            ColumnValue::Null => 1,
            ColumnValue::Int64(_) => 9,   // tag + 8 bytes
            ColumnValue::Float64(_) => 9,
            ColumnValue::Bool(_) => 2,
            ColumnValue::String(s) => 3 + s.len(), // tag + len + data
        };
    }
    size += col.null_bitmap.len(); // 1 byte per row
    size += 64; // zone_map + overhead
    size
}

/// 浼扮畻涓€缁勫垪鐨勬€诲唴瀛樺崰鐢?pub fn estimate_blocks_size(columns: &[ColumnBlock]) -> usize {
    columns.iter().map(estimate_column_size).sum()
}

// ========================================================================
// Warm 鍧?鈥?LZ4 鍘嬬缉鐨勫垪鏁版嵁
// ========================================================================

/// Warm 灞傚瓨鍌ㄥ崟鍏冿細姣忓垪涓€涓?LZ4 鍘嬬缉鍖?#[derive(Clone)]
pub struct WarmBlock {
    /// 鍧楃储寮曪紙鍦?PaxTable.blocks 涓殑浣嶇疆锛?    pub block_idx: usize,
    /// 姣忓垪鐨勫帇缂╂暟鎹?    pub compressed_columns: Vec<Option<CompressedColumn>>,
    /// 鏈帇缂╁垪鐨勫師濮嬫暟鎹紙鍘嬬缉姣斾笉澶熺殑鍒椾繚鐣欏師濮嬫暟鎹級
    pub raw_columns: Vec<Option<Vec<ColumnValue>>>,
    /// 涓婚敭锛堜繚鐣欏湪鍐呭瓨锛岀敤浜庣储寮曟煡鎵撅級
    pub keys: Vec<i64>,
    /// 鍒犻櫎鏍囪
    pub deleted: Vec<bool>,
    /// 琛屾暟
    pub row_count: usize,
    /// 鍘熷澶у皬锛堝瓧鑺傦級
    pub original_size: usize,
    /// 鍘嬬缉鍚庡ぇ灏忥紙瀛楄妭锛?    pub compressed_size: usize,
    /// 鏈€鍚庤闂椂闂?    pub last_access: Instant,
}

impl WarmBlock {
    /// 浠庡垪鏁版嵁鍒涘缓 Warm 鍧?    pub fn from_columns(
        block_idx: usize,
        keys: Vec<i64>,
        deleted: Vec<bool>,
        row_count: usize,
        columns: &[ColumnBlock],
        config: &CompressConfig,
    ) -> Self {
        let mut compressed_columns = Vec::with_capacity(columns.len());
        let mut raw_columns = Vec::with_capacity(columns.len());
        let mut original_size = 0usize;
        let mut compressed_size = 0usize;

        for col in columns {
            original_size += estimate_column_size(col);
            if let Some(cc) = pax_compress::compress_column(col, config) {
                compressed_size += cc.compressed_size;
                compressed_columns.push(Some(cc));
                raw_columns.push(None);
            } else {
                // 鍘嬬缉姣斾笉澶燂紝淇濈暀鍘熷鏁版嵁
                let raw: Vec<ColumnValue> = col.data.clone();
                compressed_size += raw.len() * 12; // 绮椾及
                compressed_columns.push(None);
                raw_columns.push(Some(raw));
            }
        }

        WarmBlock {
            block_idx,
            compressed_columns,
            raw_columns,
            keys,
            deleted,
            row_count,
            original_size,
            compressed_size,
            last_access: Instant::now(),
        }
    }

    /// 瑙ｅ帇鍥?ColumnBlock 鍒楄〃
    pub fn decompress(&self) -> io::Result<Vec<ColumnBlock>> {
        let mut columns = Vec::with_capacity(self.compressed_columns.len());
        for i in 0..self.compressed_columns.len() {
            if let Some(ref cc) = self.compressed_columns[i] {
                let data = pax_compress::decompress_column(cc)?;
                let mut col = ColumnBlock::new();
                col.data = data;
                col.row_count = self.row_count;
                col.null_bitmap = col.data.iter().map(|v| v.is_null()).collect();
                // 閲嶅缓 zone_map
                col.zone_map = Some(crate::storage::pax_backend::compute_zone_map(&col.data));
                columns.push(col);
            } else if let Some(ref raw) = self.raw_columns[i] {
                let mut col = ColumnBlock::new();
                col.data = raw.clone();
                col.row_count = self.row_count;
                col.null_bitmap = col.data.iter().map(|v| v.is_null()).collect();
                col.zone_map = Some(crate::storage::pax_backend::compute_zone_map(&col.data));
                columns.push(col);
            } else {
                columns.push(ColumnBlock::new());
            }
        }
        Ok(columns)
    }

    /// 瀹為檯鍗犵敤鍐呭瓨
    pub fn memory_usage(&self) -> usize {
        self.compressed_size + self.keys.len() * 8 + self.deleted.len()
    }
}

// ========================================================================
// 鍒嗗眰瀛樺偍绠＄悊鍣?// ========================================================================

/// 鍒嗗眰瀛樺偍閰嶇疆
#[derive(Clone)]
pub struct TieredConfig {
    /// Hot 灞傛渶澶у唴瀛橈紙瀛楄妭锛夛紝瓒呭嚭鍚庨檷绾у埌 Warm
    pub hot_budget: usize,
    /// Warm 灞傛渶澶у唴瀛橈紙瀛楄妭锛夛紝瓒呭嚭鍚庢窐姹?    pub warm_budget: usize,
    /// 鍘嬬缉閰嶇疆
    pub compress_config: CompressConfig,
}

impl Default for TieredConfig {
    fn default() -> Self {
        TieredConfig {
            hot_budget: 64 * 1024 * 1024,   // 64 MB
            warm_budget: 256 * 1024 * 1024,  // 256 MB
            compress_config: CompressConfig::default(),
        }
    }
}

impl TieredConfig {
    /// 宓屽叆寮忚澶囷細鏇村皬鐨勯绠?    pub fn embedded() -> Self {
        TieredConfig {
            hot_budget: 8 * 1024 * 1024,     // 8 MB
            warm_budget: 32 * 1024 * 1024,   // 32 MB
            compress_config: CompressConfig::embedded(),
        }
    }

    /// 鏈嶅姟鍣細鏇村ぇ鐨勯绠?    pub fn server() -> Self {
        TieredConfig {
            hot_budget: 512 * 1024 * 1024,   // 512 MB
            warm_budget: 2 * 1024 * 1024 * 1024, // 2 GB
            compress_config: CompressConfig::default(),
        }
    }
}

/// 鍧楀湪鍝釜灞?#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tier {
    /// Hot 灞?鈥?鍘熷鏁版嵁鍦ㄥ唴瀛?    Hot,
    /// Warm 灞?鈥?LZ4 鍘嬬缉鍦ㄥ唴瀛?    Warm,
    /// Cold 灞?鈥?鍦ㄧ鐩?    Cold,
}

/// 鍒嗗眰瀛樺偍缁熻
#[derive(Debug, Clone, Default)]
pub struct TieredStats {
    /// Hot 灞傚潡鏁?    pub hot_blocks: usize,
    /// Warm 灞傚潡鏁?    pub warm_blocks: usize,
    /// Cold 灞傚潡鏁帮紙纾佺洏涓婄殑锛?    pub cold_blocks: usize,
    /// Hot 灞傚唴瀛樺崰鐢?    pub hot_memory: usize,
    /// Warm 灞傚唴瀛樺崰鐢?    pub warm_memory: usize,
    /// 绱 Hot鈫扺arm 闄嶇骇娆℃暟
    pub demotions: u64,
    /// 绱 Warm鈫扝ot 鏅嬪崌娆℃暟
    pub promotions: u64,
    /// 绱 Warm鈫扖old 娣樻卑娆℃暟
    pub evictions: u64,
    /// 绱鑺傜渷鐨勫唴瀛橈紙瀛楄妭锛?    pub memory_saved: usize,
}

/// 鍒嗗眰瀛樺偍绠＄悊鍣?///
/// 绠＄悊 PaxBlock 鐨勪笁灞傜敓鍛藉懆鏈燂細
///   - 鍐欏叆鏃剁洿鎺ヨ繘 Hot
///   - Hot 瓒呴绠楁椂锛孡RU 鍧楅檷绾у埌 Warm锛圠Z4 鍘嬬缉锛?///   - Warm 瓒呴绠楁椂锛孡RU 鍧楁窐姹帮紙閲婃斁鍐呭瓨锛屾暟鎹粛鍦ㄧ鐩?.pax 鏂囦欢涓級
///   - 璁块棶 Warm 鍧楁椂锛岃В鍘嬫檵鍗囧埌 Hot
pub struct TieredStore {
    /// 閰嶇疆
    config: TieredConfig,
    /// Hot 灞傦細block_idx 鈫?鍐呭瓨澶у皬
    hot_blocks: HashMap<usize, usize>,
    /// Hot 灞?LRU 闃熷垪锛堟渶鑰佺殑鍦ㄥ墠锛?    hot_lru: VecDeque<usize>,
    /// Hot 灞傛€诲唴瀛?    hot_memory: usize,
    /// Warm 灞傦細block_idx 鈫?WarmBlock
    warm_blocks: HashMap<usize, WarmBlock>,
    /// Warm 灞?LRU 闃熷垪
    warm_lru: VecDeque<usize>,
    /// Warm 灞傛€诲唴瀛?    warm_memory: usize,
    /// Cold 灞傚潡绱㈠紩闆嗗悎
    cold_blocks: Vec<usize>,
    /// 缁熻
    stats: TieredStats,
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

    /// 闄嶇骇涓€涓?Hot 鍧楀埌 Warm
    ///
    /// 杩斿洖琚檷绾х殑 block_idx锛堣皟鐢ㄦ柟闇€瑕佺敤 columns 鍙傛暟鍘嬬缉鏁版嵁锛?    /// 杩斿洖 None 濡傛灉娌℃湁闇€瑕侀檷绾х殑鍧?    pub fn demote_one(&mut self) -> Option<usize> {
        // 浠?LRU 澶撮儴鍙栨渶鑰佺殑鍧?        let block_idx = self.hot_lru.pop_front()?;
        let size = self.hot_blocks.remove(&block_idx)?;
        self.hot_memory -= size;

        // 璋冪敤鏂归渶瑕佸湪澶栭儴鎻愪緵鍒楁暟鎹苟鍒涘缓 WarmBlock
        // 杩欓噷鍙仛绨胯锛屽疄闄呭帇缂╁湪 demote_block() 涓?        Some(block_idx)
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
            block_idx,
            keys,
            deleted,
            row_count,
            columns,
            &self.config.compress_config,
        );

        let warm_size = warm.memory_usage();
        self.stats.memory_saved += warm.original_size.saturating_sub(warm_size);

        // 浠?Hot 灞傜Щ闄?        if let Some(size) = self.hot_blocks.remove(&block_idx) {
            self.hot_memory -= size;
            if let Some(pos) = self.hot_lru.iter().position(|&x| x == block_idx) {
                self.hot_lru.remove(pos);
            }
        }

        // 鍔犲叆 Warm 灞?        self.warm_blocks.insert(block_idx, warm);
        self.warm_lru.push_back(block_idx);
        self.warm_memory += warm_size;
        self.stats.demotions += 1;
    }

    // ----------------------------------------------------------------
    // 娣樻卑: Warm 鈫?Cold
    // ----------------------------------------------------------------

    /// 娣樻卑涓€涓?Warm 鍧楀埌 Cold
    ///
    /// 杩斿洖琚窐姹扮殑 WarmBlock锛堣皟鐢ㄦ柟鍙€夊啓纾佺洏锛?    /// 杩斿洖 None 濡傛灉 Warm 灞備负绌?    pub fn evict_one(&mut self) -> Option<WarmBlock> {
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

        // 浠?warm LRU 涓Щ闄?        if let Some(pos) = self.warm_lru.iter().position(|&x| x == block_idx) {
            self.warm_lru.remove(pos);
        }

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

    // ----------------------------------------------------------------
    // 鑷姩鏁寸悊锛堝畾鏈熻皟鐢級
    // ----------------------------------------------------------------

    /// 鏁寸悊鍐呭瓨锛氶檷绾?Hot 瓒呴绠楃殑鍧楋紝娣樻卑 Warm 瓒呴绠楃殑鍧?    ///
    /// 杩斿洖闇€瑕侀檷绾х殑 Hot 鍧楃储寮曞垪琛紙璋冪敤鏂归渶瑕佹彁渚涘垪鏁版嵁锛?    pub fn needs_demotion(&self) -> Vec<usize> {
        if !self.hot_over_budget() {
            return Vec::new();
        }
        // 璁＄畻闇€瑕侀噴鏀惧灏?        let excess = self.hot_memory.saturating_sub(self.config.hot_budget);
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

    /// 娣樻卑 Warm 灞傝秴棰勭畻鐨勫潡
    ///
    /// 杩斿洖琚窐姹扮殑 WarmBlock 鍒楄〃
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
    // 缁熻
    // ----------------------------------------------------------------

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

    /// 閲嶇疆锛堜笉鍒犻櫎鏁版嵁锛屽彧娓呯┖缁熻锛?    pub fn reset_stats(&mut self) {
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
            if let Some(pos) = self.warm_lru.iter().position(|&x| x == block_idx) {
                self.warm_lru.remove(pos);
            }
        }
        self.cold_blocks.retain(|&x| x != block_idx);
    }
}

// ========================================================================
// 娴嬭瘯
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn make_column(values: Vec<ColumnValue>) -> ColumnBlock {
        let mut col = ColumnBlock::new();
        col.data = values;
        col.row_count = col.data.len();
        col.null_bitmap = col.data.iter().map(|v| v.is_null()).collect();
        col
    }

    #[test]
    fn test_estimate_column_size() {
        let col = make_column(vec![
            ColumnValue::Int64(42),
            ColumnValue::Int64(100),
            ColumnValue::Null,
        ]);
        let size = estimate_column_size(&col);
        assert!(size > 0);
        // 2 * 9 (Int64) + 1 (Null) + 3 (null_bitmap) + 64 (overhead) = 86
        assert_eq!(size, 86);
    }

    #[test]
    fn test_warm_block_roundtrip() {
        let columns = vec![
            make_column(vec![
                ColumnValue::Int64(1),
                ColumnValue::Int64(2),
                ColumnValue::Int64(3),
            ]),
            make_column(vec![
                ColumnValue::String("hello".into()),
                ColumnValue::String("world".into()),
                ColumnValue::Null,
            ]),
        ];

        let warm = WarmBlock::from_columns(
            0,
            vec![1, 2, 3],
            vec![false, false, false],
            3,
            &columns,
            &CompressConfig::default(),
        );

        assert!(warm.original_size > 0);
        assert!(warm.compressed_size > 0);

        // 瑙ｅ帇鍥炴潵
        let decompressed = warm.decompress().unwrap();
        assert_eq!(decompressed.len(), 2);

        // 绗竴鍒楋細Int64
        assert_eq!(decompressed[0].data.len(), 3);
        assert!(matches!(decompressed[0].data[0], ColumnValue::Int64(1)));

        // 绗簩鍒楋細String
        assert_eq!(decompressed[1].data.len(), 3);
        assert!(matches!(decompressed[1].data[0], ColumnValue::String(_)));
    }

    #[test]
    fn test_tiered_store_basic() {
        let config = TieredConfig {
            hot_budget: 1000, // 寰堝皬鐨勯绠?            warm_budget: 2000,
            compress_config: CompressConfig::default(),
        };
        let mut store = TieredStore::new(config);

        // 娉ㄥ唽 3 涓?Hot 鍧?        store.register_hot(0, 400);
        store.register_hot(1, 400);
        store.register_hot(2, 400); // 鎬诲叡 1200 > 1000

        assert!(store.hot_over_budget());
        assert_eq!(store.hot_blocks.len(), 3);

        let stats = store.stats();
        assert_eq!(stats.hot_blocks, 3);
    }

    #[test]
    fn test_tiered_store_demote() {
        let config = TieredConfig {
            hot_budget: 500,
            warm_budget: 5000,
            compress_config: CompressConfig::default(),
        };
        let mut store = TieredStore::new(config);

        store.register_hot(0, 300);
        store.register_hot(1, 300); // 600 > 500

        // 闇€瑕侀檷绾?        let needs = store.needs_demotion();
        assert!(!needs.is_empty());
        assert_eq!(needs[0], 0); // 鏈€鑰佺殑鍏堥檷绾?
        // 鎵ц闄嶇骇
        let columns = vec![
            make_column(vec![ColumnValue::Int64(1), ColumnValue::Int64(2)]),
        ];
        store.demote_block(0, vec![1, 2], vec![false, false], 2, &columns);

        assert_eq!(store.tier_of(0), Tier::Warm);
        assert_eq!(store.tier_of(1), Tier::Hot);

        let stats = store.stats();
        assert_eq!(stats.demotions, 1);
    }

    #[test]
    fn test_tiered_store_promote() {
        let config = TieredConfig {
            hot_budget: 10000,
            warm_budget: 10000,
            compress_config: CompressConfig::default(),
        };
        let mut store = TieredStore::new(config);

        // 鐩存帴鍒涘缓 Warm 鍧?        let columns = vec![
            make_column(vec![ColumnValue::Int64(42), ColumnValue::Int64(99)]),
        ];
        store.demote_block(5, vec![1, 2], vec![false, false], 2, &columns);

        assert_eq!(store.tier_of(5), Tier::Warm);

        // 鏅嬪崌鍥?Hot
        let (decompressed, keys, deleted, row_count) = store.promote_block(5).unwrap();
        assert_eq!(store.tier_of(5), Tier::Hot);
        assert_eq!(keys, vec![1, 2]);
        assert_eq!(row_count, 2);
        assert_eq!(decompressed.len(), 1);

        let stats = store.stats();
        assert_eq!(stats.promotions, 1);
    }

    #[test]
    fn test_tiered_store_evict() {
        let config = TieredConfig {
            hot_budget: 10000,
            warm_budget: 1, // 鏋佸皬鐨?Warm 棰勭畻锛岀‘淇濊秴棰勭畻
            compress_config: CompressConfig::default(),
        };
        let mut store = TieredStore::new(config);

        let columns = vec![
            make_column(vec![ColumnValue::Int64(1), ColumnValue::Int64(2)]),
        ];
        store.demote_block(0, vec![1, 2], vec![false, false], 2, &columns);
        store.demote_block(1, vec![3, 4], vec![false, false], 2, &columns);

        // Warm 鑲畾瓒呴绠楋紙budget=1锛?        assert!(store.warm_over_budget());

        // 娣樻卑瓒呴绠楃殑
        let evicted = store.evict_over_budget();
        assert!(!evicted.is_empty());

        // 琚窐姹扮殑搴旇鍦?Cold
        assert_eq!(store.tier_of(evicted[0].block_idx), Tier::Cold);
    }

    #[test]
    fn test_tiered_store_touch_lru() {
        let config = TieredConfig {
            hot_budget: 10000,
            warm_budget: 10000,
            compress_config: CompressConfig::default(),
        };
        let mut store = TieredStore::new(config);

        store.register_hot(0, 100);
        store.register_hot(1, 100);
        store.register_hot(2, 100);

        // Touch 鍧?0锛屼娇鍏跺彉涓烘渶鏂?        store.touch_hot(0);

        // LRU 灏鹃儴搴旇鏄渶鏂扮殑
        assert_eq!(*store.hot_lru.back().unwrap(), 0);

        // 闇€瑕侀檷绾ф椂锛屽潡 1 搴旇鍏堣閫変腑锛堟渶鑰佹湭 touch 鐨勶級
        let needs = store.needs_demotion();
        if !needs.is_empty() {
            assert_eq!(needs[0], 1);
        }
    }

    #[test]
    fn test_tiered_store_stats_summary() {
        let store = TieredStore::new(TieredConfig::default());
        let summary = store.stats_summary();
        assert!(summary.contains("Hot(0 blocks"));
        assert!(summary.contains("Warm(0 blocks"));
    }

    #[test]
    fn test_tiered_store_remove() {
        let config = TieredConfig::default();
        let mut store = TieredStore::new(config);

        store.register_hot(0, 100);
        store.register_hot(1, 200);

        store.remove_block(0);
        assert_eq!(store.tier_of(0), Tier::Cold); // 涓嶅湪浠讳綍灞?        assert_eq!(store.tier_of(1), Tier::Hot);
        assert_eq!(store.stats().hot_blocks, 1);
    }

    #[test]
    fn test_warm_block_memory_usage() {
        let columns = vec![
            make_column(vec![ColumnValue::Int64(1), ColumnValue::Int64(2), ColumnValue::Int64(3)]),
        ];
        let warm = WarmBlock::from_columns(
            0,
            vec![1, 2, 3],
            vec![false, false, false],
            3,
            &columns,
            &CompressConfig::default(),
        );

        let usage = warm.memory_usage();
        assert!(usage > 0);
        assert!(usage < warm.original_size); // 鍘嬬缉鍚庡簲璇ユ洿灏?    }

    #[test]
    fn test_config_presets() {
        let default = TieredConfig::default();
        assert_eq!(default.hot_budget, 64 * 1024 * 1024);

        let embedded = TieredConfig::embedded();
        assert_eq!(embedded.hot_budget, 8 * 1024 * 1024);

        let server = TieredConfig::server();
        assert_eq!(server.hot_budget, 512 * 1024 * 1024);
    }
}
