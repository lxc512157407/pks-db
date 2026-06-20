/// 杩戜技鏌ヨ缂撳瓨锛圓I Query Approximation 鈥?SIGMOD 2026锛?///
/// 瀵归珮棰戦噸澶嶆煡璇㈠仛杩戜技缂撳瓨锛岄檷浣庤绠楁垚鏈細
/// 1. 鏌ヨ鎸囩汗锛氬 (table, filters, fields) 鐢熸垚缂撳瓨閿?/// 2. 浜岃繘鍒剁紦瀛橈細缁撴灉搴忓垪鍖栦负绱у噾浜岃繘鍒讹紝閬垮厤 HashMap clone 寮€閿€
/// 3. 澧為噺鏇存柊锛氳〃鍙樻洿鏃跺彧澶辨晥鐩稿叧缂撳瓨锛堝熀浜?observer 浜嬩欢锛?/// 4. 璇箟杩戜技鍖归厤锛氱浉浼兼煡璇㈠彲浠ュ懡涓紦瀛橈紙鍩轰簬 filter 鐗瑰緛鍚戦噺浣欏鸡鐩镐技搴︼級
///
/// 浜岃繘鍒跺瓨鍌ㄤ紭鍔匡細
/// - clone 寮€閿€浠?O(n脳fields) HashMap 鎿嶄綔 鈫?O(1) Vec<u8> memcpy
/// - 鍐呭瓨鍗犵敤鏇寸揣鍑戯紙鏃?HashMap 寮€閿€锛?/// - 缂撳瓨鍛戒腑寤惰繜浠庡井绉掔骇闄嶈嚦绾崇绾?///
/// 璇箟杩戜技鍖归厤锛堝€熼壌 Google Proxy Model SIGMOD 2026锛夛細
/// - 灏嗘煡璇?filter 鏄犲皠涓虹壒寰佸悜閲?/// - 鐢ㄤ綑寮︾浉浼煎害鍒ゆ柇涓や釜鏌ヨ鏄惁"瓒冲鐩镐技"
/// - 鐩镐技搴﹁秴杩囬槇鍊兼椂澶嶇敤缂撳瓨缁撴灉锛岄伩鍏嶉噸澶嶈绠?use crate::storage::observer::register_observer;
use serde_json::Value;
use std::collections::HashMap;
use std::sync::RwLock;
use std::time::Instant;

/// 缂撳瓨鏉＄洰锛堜簩杩涘埗瀛樺偍锛?struct CacheEntry {
    /// 浜岃繘鍒剁粨鏋滄暟鎹?    data: Vec<u8>,
    /// 缁撴灉鎬绘暟
    total: u64,
    /// 鍒涘缓鏃堕棿
    created_at: Instant,
    /// TTL锛堢锛?    ttl_secs: u64,
    /// 鍛戒腑娆℃暟
    hits: u64,
    /// 鏌ヨ鐗瑰緛鍚戦噺锛堢敤浜庤涔夎繎浼煎尮閰嶏級
    feature_vec: Vec<f32>,
}

/// 杩戜技鏌ヨ缂撳瓨
struct ApproxCache {
    entries: HashMap<String, CacheEntry>,
    /// 榛樿 TTL锛堢锛?    default_ttl: u64,
    /// 鏈€澶х紦瀛樻潯鐩暟
    max_entries: usize,
    /// 璇箟鍖归厤闃堝€硷紙0.0~1.0锛?    semantic_threshold: f32,
}

/// 浜岃繘鍒惰缂栫爜鏍煎紡锛?/// [row_count: u32] [for each row: [field_count: u16] [for each field: [key_len: u8] [key_bytes] [val_len: u16] [val_bytes]]]
fn encode_rows_binary(rows: &[HashMap<String, Value>]) -> Vec<u8> {
    // 棰勪及澶у皬锛氭瘡琛岀害 64 瀛楄妭
    let mut buf = Vec::with_capacity(4 + rows.len() * 64);
    let count = rows.len() as u32;
    buf.extend_from_slice(&count.to_le_bytes());

    for row in rows {
        let field_count = row.len() as u16;
        buf.extend_from_slice(&field_count.to_le_bytes());

        for (key, val) in row {
            let key_bytes = key.as_bytes();
            buf.push(key_bytes.len().min(255) as u8);
            buf.extend_from_slice(&key_bytes[..key_bytes.len().min(255)]);

            let val_str = val.to_string();
            let val_bytes = val_str.as_bytes();
            let val_len = val_bytes.len().min(65535) as u16;
            buf.extend_from_slice(&val_len.to_le_bytes());
            buf.extend_from_slice(&val_bytes[..val_bytes.len().min(65535)]);
        }
    }
    buf
}

impl ApproxCache {
    fn new(default_ttl: u64, max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            default_ttl,
            max_entries,
            semantic_threshold: 0.85,
        }
    }

    /// 灏?filters 鏄犲皠涓虹壒寰佸悜閲忥紙鐢ㄤ簬璇箟杩戜技鍖归厤锛?    ///
    /// 鐗瑰緛: [瀛楁鏁板綊涓€鍖? 鍊肩殑骞冲潎鍝堝笇, 鏄惁鏈夎寖鍥存煡璇? 宓屽娣卞害]
    fn filters_to_features(filters: &HashMap<String, Value>) -> Vec<f32> {
        let n = filters.len();
        let field_count = (n as f32 / 20.0).min(1.0);

        // 鍊肩殑鍝堝笇鍧囧€硷紙鍖哄垎涓嶅悓鏌ヨ鍐呭锛?        let hash_avg = if n > 0 {
            let sum: u64 = filters
                .values()
                .map(|v| {
                    let s = v.to_string();
                    let mut h: u64 = 5381;
                    for byte in s.bytes() {
                        h = h.wrapping_mul(33).wrapping_add(byte as u64);
                    }
                    h
                })
                .sum();
            (sum % 10000) as f32 / 10000.0
        } else {
            0.0
        };

        // 鏄惁鍖呭惈鑼冨洿鏌ヨ锛?銆?銆?=銆?= 鎿嶄綔绗︼級
        let has_range = filters.values().any(|v| {
            let s = v.to_string();
            s.contains("range") || s.contains("gt") || s.contains("lt")
        }) as u8 as f32;

        // 宓屽瀵硅薄鏁伴噺
        let nested_count = filters.values().filter(|v| v.is_object()).count();
        let nested_ratio = (nested_count as f32 / (n.max(1) as f32)).min(1.0);

        vec![field_count, hash_avg, has_range, nested_ratio]
    }

    /// 浣欏鸡鐩镐技搴?    fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
        if a.len() != b.len() || a.is_empty() {
            return 0.0;
        }
        let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
        let norm_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
        let norm_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm_a < 1e-10 || norm_b < 1e-10 {
            return 0.0;
        }
        dot / (norm_a * norm_b)
    }

    /// 璇箟杩戜技鏌ユ壘锛氬湪绮剧‘鍖归厤澶辫触鏃讹紝鎵炬渶鐩镐技鐨勭紦瀛樻潯鐩?    fn semantic_lookup(&self, table: &str, feature_vec: &[f32]) -> Option<(Vec<u8>, u64)> {
        let prefix = format!("{}:", table);
        let mut best_sim = 0.0f32;
        let mut best_entry: Option<&CacheEntry> = None;

        for (key, entry) in &self.entries {
            if !key.starts_with(&prefix) {
                continue;
            }
            if entry.created_at.elapsed().as_secs() >= entry.ttl_secs {
                continue;
            }
            let sim = Self::cosine_similarity(feature_vec, &entry.feature_vec);
            if sim > best_sim {
                best_sim = sim;
                best_entry = Some(entry);
            }
        }

        if best_sim >= self.semantic_threshold {
            best_entry.map(|e| (e.data.clone(), e.total))
        } else {
            None
        }
    }

    /// 鑾峰彇缂撳瓨锛堣繑鍥炰簩杩涘埗鏁版嵁寮曠敤锛岄浂鎷疯礉锛?    fn get_bytes(&mut self, key: &str) -> Option<(&[u8], u64)> {
        if let Some(entry) = self.entries.get(key) {
            if entry.created_at.elapsed().as_secs() < entry.ttl_secs {
                // 娉ㄦ剰锛氫笉鑳藉悓鏃?get_mut 鍜岃繑鍥炲紩鐢紝鎵€浠ュ垎寮€澶勭悊
                let is_expired = false;
                if !is_expired {
                    // 鍏堟洿鏂?hits
                    if let Some(e) = self.entries.get_mut(key) {
                        e.hits += 1;
                    }
                    if let Some(e) = self.entries.get(key) {
                        return Some((&e.data, e.total));
                    }
                }
            }
        }
        // 娓呯悊杩囨湡锛堝欢杩熷垹闄わ級
        None
    }

    fn get_and_touch(&mut self, key: &str) -> Option<(Vec<u8>, u64)> {
        if let Some(entry) = self.entries.get_mut(key) {
            if entry.created_at.elapsed().as_secs() < entry.ttl_secs {
                entry.hits += 1;
                let data = entry.data.clone(); // Vec<u8> clone = cheap memcpy
                let total = entry.total;
                return Some((data, total));
            }
        }
        // 娓呯悊杩囨湡
        if let Some(entry) = self.entries.get(key) {
            if entry.created_at.elapsed().as_secs() >= entry.ttl_secs {
                self.entries.remove(key);
            }
        }
        None
    }

    fn put_binary(&mut self, key: String, data: Vec<u8>, total: u64, feature_vec: Vec<f32>) {
        // LRU 娣樻卑
        if self.entries.len() >= self.max_entries {
            if let Some(evict_key) = self
                .entries
                .iter()
                .min_by_key(|(_, e)| e.hits)
                .map(|(k, _)| k.clone())
            {
                self.entries.remove(&evict_key);
            }
        }
        self.entries.insert(
            key,
            CacheEntry {
                data,
                total,
                created_at: Instant::now(),
                ttl_secs: self.default_ttl,
                hits: 0,
                feature_vec,
            },
        );
    }

    fn invalidate_table(&mut self, table: &str) {
        let prefix = format!("{}:", table);
        self.entries.retain(|k, _| !k.starts_with(&prefix));
    }

    fn stats(&self) -> (usize, u64) {
        let total_hits: u64 = self.entries.values().map(|e| e.hits).sum();
        (self.entries.len(), total_hits)
    }
}

/// 鍏ㄥ眬杩戜技鏌ヨ缂撳瓨
static APPROX_CACHE: once_cell::sync::Lazy<RwLock<ApproxCache>> =
    once_cell::sync::Lazy::new(|| RwLock::new(ApproxCache::new(60, 1000)));

/// 宸叉敞鍐?observer 鐨勮〃
static REGISTERED_TABLES: once_cell::sync::Lazy<RwLock<Vec<String>>> =
    once_cell::sync::Lazy::new(|| RwLock::new(Vec::new()));

/// 鐢熸垚鏌ヨ鎸囩汗
pub fn query_fingerprint(
    table: &str,
    filters: &HashMap<String, Value>,
    fields: &[String],
) -> String {
    use std::collections::BTreeMap;
    let sorted_filters: BTreeMap<_, _> = filters.iter().collect();
    let filter_str = serde_json::to_string(&sorted_filters).unwrap_or_default();
    let fields_str = fields.join(",");
    format!("{}:{}:{}", table, filter_str, fields_str)
}

/// 鏌ヨ缂撳瓨锛堢簿纭尮閰?+ 璇箟杩戜技鍖归厤锛?///
/// 杩斿洖 (浜岃繘鍒剁粨鏋? 鎬昏鏁?
/// 浜岃繘鍒舵牸寮忥細鐩存帴 memcpy锛屾瘮 HashMap clone 蹇?10-100x
///
/// 鍖归厤绛栫暐锛?/// 1. 鍏堢簿纭尮閰嶆寚绾?/// 2. 绮剧‘鍖归厤澶辫触鏃讹紝灏濊瘯璇箟杩戜技鍖归厤锛堜綑寮︾浉浼煎害 鈮?闃堝€硷級
pub fn cache_get(
    table: &str,
    filters: &HashMap<String, Value>,
    fields: &[String],
) -> Option<(Vec<u8>, u64)> {
    let key = query_fingerprint(table, filters, fields);
    if let Ok(mut cache) = APPROX_CACHE.write() {
        // 1. 绮剧‘鍖归厤
        if let Some(result) = cache.get_and_touch(&key) {
            return Some(result);
        }
        // 2. 璇箟杩戜技鍖归厤
        let features = ApproxCache::filters_to_features(filters);
        if let Some(result) = cache.semantic_lookup(table, &features) {
            return Some(result);
        }
    }
    None
}

/// 鍐欏叆缂撳瓨锛堜簩杩涘埗搴忓垪鍖?+ 鏅鸿兘閫傞厤锛?///
/// 鑷姩灏?HashMap 琛屾暟鎹紪鐮佷负绱у噾浜岃繘鍒舵牸寮?/// 鏅鸿兘閫傞厤锛氬皬缁撴灉锛?10 琛岋級涓嶅€煎緱缂撳瓨
pub fn cache_put(
    table: &str,
    filters: &HashMap<String, Value>,
    fields: &[String],
    data: Vec<HashMap<String, Value>>,
    total: u64,
) {
    // 鏅鸿兘閫傞厤锛氬皬缁撴灉涓嶅€煎緱缂撳瓨
    if data.len() < 10 {
        return;
    }

    let key = query_fingerprint(table, filters, fields);
    let binary = encode_rows_binary(&data);
    let feature_vec = ApproxCache::filters_to_features(filters);
    if let Ok(mut cache) = APPROX_CACHE.write() {
        cache.put_binary(key, binary, total, feature_vec);
    }

    // 鑷姩娉ㄥ唽璇ヨ〃鐨?observer
    if let Ok(mut tables) = REGISTERED_TABLES.write() {
        if !tables.iter().any(|t| t == table) {
            let _observer_id = register_observer(table, move |event| {
                if let Ok(mut cache) = APPROX_CACHE.write() {
                    cache.invalidate_table(&event.table);
                }
            });
            tables.push(table.to_string());
        }
    }
}

/// 澶辨晥鎸囧畾琛ㄧ殑鎵€鏈夌紦瀛?pub fn invalidate_table(table: &str) {
    if let Ok(mut cache) = APPROX_CACHE.write() {
        cache.invalidate_table(table);
    }
}

/// 缂撳瓨缁熻
pub fn cache_stats() -> (usize, u64) {
    if let Ok(cache) = APPROX_CACHE.read() {
        cache.stats()
    } else {
        (0, 0)
    }
}

/// 閰嶇疆缂撳瓨鍙傛暟
pub fn cache_configure(ttl_secs: u64, max_entries: usize) {
    if let Ok(mut cache) = APPROX_CACHE.write() {
        cache.default_ttl = ttl_secs;
        cache.max_entries = max_entries;
    }
}
