/// 鍒嗙墖 seqlock 鍝堝笇绱㈠紩
///
/// 鏀硅繘鑷?emdb index.rs锛?/// 1. 鍝堝笇鍑芥暟浣跨敤 wyhash 鍙岃川鏁版贩鍚堬紙閬垮厤 FxHash 鐨勭粨鏋勫寲纰版挒锛?/// 2. overflow map 鏀寔閫€鍖栧洖 OCCUPIED锛坋mdb 姘镐笉閫€鍖栵級
/// 3. 绾挎€ф帰娴?+ tombstone 澶嶇敤锛堜笌 emdb 涓€鑷达級
/// 4. 璇昏矾寰? seqlock 鏃犻攣锛堜笌 emdb 涓€鑷达級
///
/// 鍐呭瓨妯″瀷:
///   64 鍒嗙墖 脳 鍒濆 1024 妲?脳 32 bytes/妲?= 2 MB
///   璐熻浇鍥犲瓙 0.75 瑙﹀彂鎵╁锛堜笌 emdb 涓€鑷达級
use parking_lot::RwLock;
use std::collections::HashMap;
use std::sync::atomic::{compiler_fence, AtomicU64, AtomicU8, Ordering};

// 鈹€鈹€ 甯搁噺 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// 鍒嗙墖鏁伴噺锛屽繀椤绘槸 2 鐨勫箓
const NUM_SHARDS: usize = 64;

/// 姣忎釜鍒嗙墖鍒濆妲戒綅鏁?const INITIAL_CAPACITY: usize = 1024;

/// 璐熻浇鍥犲瓙闃堝€? (occupied + tombstones) / capacity > 3/4 鏃舵墿瀹?#[allow(dead_code)]
const LOAD_FACTOR_NUM: usize = 3;
#[allow(dead_code)]
const LOAD_FACTOR_DEN: usize = 4;

// 鈹€鈹€ 妲戒綅鐘舵€?鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

const STATE_EMPTY: u8 = 0;
const STATE_OCCUPIED: u8 = 1;
const STATE_TOMBSTONE: u8 = 2;
const STATE_OVERFLOW: u8 = 3;

// 鈹€鈹€ 鍝堝笇鍑芥暟 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// wyhash 椋庢牸鍙岃川鏁版贩鍚堬紝閬垮厤 FxHash 瀵圭粨鏋勫寲 key 鐨勭鎾為棶棰?/// 鍙傝€?emdb v0.9.6+ 鐨?hash_key 瀹炵幇
const PRIME_1: u64 = 0xa076_1d64_78bd_642f;
const PRIME_2: u64 = 0xe703_7ed1_a0b4_28db;

#[inline]
pub fn hash_key(key: &[u8]) -> u64 {
    let len = key.len();
    let mut hash = (len as u64).wrapping_mul(PRIME_1);

    // 姣?16 瀛楄妭涓€缁勶紝涓よ矾骞惰娣峰悎
    let mut i = 0;
    while i + 16 <= len {
        let a = u64::from_le_bytes(key[i..i + 8].try_into().unwrap());
        let b = u64::from_le_bytes(key[i + 8..i + 16].try_into().unwrap());
        hash ^= a.wrapping_mul(PRIME_1).rotate_left(32) ^ b.wrapping_mul(PRIME_2);
        i += 16;
    }

    // 澶勭悊灏鹃儴 8 瀛楄妭
    if i + 8 <= len {
        let a = u64::from_le_bytes(key[i..i + 8].try_into().unwrap());
        hash ^= a.wrapping_mul(PRIME_1);
        i += 8;
    }

    // 澶勭悊鍓╀綑 < 8 瀛楄妭
    if i < len {
        let mut buf = [0u8; 8];
        buf[..len - i].copy_from_slice(&key[i..]);
        hash ^= u64::from_le_bytes(buf).wrapping_mul(PRIME_2);
    }

    // Murmur3 fmix64 闆穿
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(0xff51_afd7_ed55_8ccd);
    hash ^= hash >> 33;
    hash = hash.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    hash ^= hash >> 33;
    hash
}

// 鈹€鈹€ 妲戒綅 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// 32 瀛楄妭瀵归綈鐨勫師瀛愭Ы浣?/// 鍔犲叆 h2锛坔ash 楂?8 浣嶏級鐢ㄤ簬 Swiss Table 椋庢牸蹇€熻繃婊?#[repr(C, align(32))]
struct Slot {
    /// seqlock 璁℃暟鍣細鍋舵暟 = 绋冲畾鍙锛屽鏁?= 鍐欏叆涓?    seq: AtomicU64,
    /// STATE_EMPTY / OCCUPIED / TOMBSTONE / OVERFLOW
    state: AtomicU8,
    /// h2: hash 楂?8 浣嶏紝鐢ㄤ簬蹇€熻繃婊わ紙Swiss Table 鏍稿績鎬濇兂锛?    h2: AtomicU8,
    /// 瀹屾暣 64-bit 鍝堝笇
    hash: AtomicU64,
    /// 鏂囦欢鍋忕Щ
    offset: AtomicU64,
}

/// 璁＄畻 h2锛坔ash 楂?8 浣嶏級
#[inline]
fn h2(hash: u64) -> u8 {
    (hash >> 56) as u8
}

impl Slot {
    const fn new() -> Self {
        Self {
            seq: AtomicU64::new(0),
            state: AtomicU8::new(STATE_EMPTY),
            h2: AtomicU8::new(0),
            hash: AtomicU64::new(0),
            offset: AtomicU64::new(0),
        }
    }

    /// Seqlock 璇伙細杩斿洖蹇収鎴?None锛堝啓鍏ヤ腑锛岄渶閲嶈瘯锛?    #[inline]
    fn read(&self) -> Option<SlotSnapshot> {
        let s0 = self.seq.load(Ordering::Acquire);
        if s0 & 1 == 1 {
            return None;
        }
        let state = self.state.load(Ordering::Relaxed);
        let h2 = self.h2.load(Ordering::Relaxed);
        let hash = self.hash.load(Ordering::Relaxed);
        let offset = self.offset.load(Ordering::Relaxed);
        compiler_fence(Ordering::Acquire);
        let s1 = self.seq.load(Ordering::Acquire);
        if s0 == s1 {
            Some(SlotSnapshot {
                state,
                h2,
                hash,
                offset,
            })
        } else {
            None
        }
    }

    /// 鑾峰彇 seqlock 鍐欓攣锛圕AS 鍋舵暟 鈫?濂囨暟锛夛紝杩斿洖鍘熷 seq 鍊?    #[inline]
    fn acquire_write(&self) -> u64 {
        loop {
            let s = self.seq.load(Ordering::Acquire);
            if s & 1 == 0 {
                if self
                    .seq
                    .compare_exchange_weak(s, s | 1, Ordering::Acquire, Ordering::Relaxed)
                    .is_ok()
                {
                    return s;
                }
            }
            std::hint::spin_loop();
        }
    }

    /// 閲婃斁 seqlock锛坥riginal + 2锛?    #[inline]
    fn release_write(&self, original: u64) {
        self.seq.store(original.wrapping_add(2), Ordering::Release);
    }
}

#[derive(Clone, Copy, Debug)]
struct SlotSnapshot {
    state: u8,
    h2: u8,
    hash: u64,
    offset: u64,
}

// 鈹€鈹€ 鍒嗙墖 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

struct Shard {
    /// RwLock锛氳閿佺敤浜庢甯歌鍐欙紝鍐欓攣浠呯敤浜庢墿瀹?    inner: RwLock<ShardInner>,
}

struct ShardInner {
    slots: Box<[Slot]>,
    capacity: usize,
    tombstones: usize,
    /// 64-bit 纰版挒婧㈠嚭琛細hash 鈫?Vec<(key, offset)>
    overflow: parking_lot::Mutex<HashMap<u64, Vec<(Vec<u8>, u64)>>>,
}

impl ShardInner {
    fn new(capacity: usize) -> Self {
        let mut slot_vec = Vec::with_capacity(capacity);
        for _ in 0..capacity {
            slot_vec.push(Slot::new());
        }
        Self {
            slots: slot_vec.into_boxed_slice(),
            capacity,
            tombstones: 0,
            overflow: parking_lot::Mutex::new(HashMap::new()),
        }
    }

    fn mask(&self) -> usize {
        self.capacity - 1
    }

    /// 绾挎€ф帰娴嬫煡鎵炬Ы浣?    fn probe(&self, hash: u64) -> ProbeIter<'_> {
        ProbeIter {
            slots: &self.slots,
            mask: self.mask(),
            start: hash as usize & self.mask(),
            i: 0,
            capacity: self.capacity,
        }
    }

    #[inline]
    fn overflow(&self) -> parking_lot::MutexGuard<'_, HashMap<u64, Vec<(Vec<u8>, u64)>>> {
        self.overflow.lock()
    }

    #[inline]
    fn overflow_mut(&self) -> parking_lot::MutexGuard<'_, HashMap<u64, Vec<(Vec<u8>, u64)>>> {
        self.overflow.lock()
    }
}

struct ProbeIter<'a> {
    #[allow(dead_code)]
    slots: &'a [Slot],
    mask: usize,
    start: usize,
    i: usize,
    capacity: usize,
}

impl<'a> Iterator for ProbeIter<'a> {
    type Item = usize;

    fn next(&mut self) -> Option<usize> {
        if self.i < self.capacity {
            let idx = (self.start + self.i) & self.mask;
            self.i += 1;
            Some(idx)
        } else {
            None
        }
    }
}

// 鈹€鈹€ 鍏叡鎿嶄綔缁撴灉 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

#[derive(Debug)]
pub enum ReplaceResult {
    /// 鏂版彃鍏ワ紝鏃犳棫鍊?    Inserted,
    /// 鏇挎崲浜嗘棫鍊硷紝杩斿洖鏃у亸绉?    Replaced(u64),
    /// 闇€瑕佹墿瀹瑰悗閲嶈瘯
    NeedGrow,
}

// 鈹€鈹€ Index 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

pub struct Index {
    shards: Vec<Shard>,
}

impl std::fmt::Debug for Index {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Index")
            .field("shard_count", &self.shards.len())
            .finish()
    }
}

impl Index {
    pub fn new() -> Self {
        let shards: Vec<Shard> = (0..NUM_SHARDS)
            .map(|_| Shard {
                inner: RwLock::new(ShardInner::new(INITIAL_CAPACITY)),
            })
            .collect();
        Self { shards }
    }

    #[inline]
    fn shard_index(&self, hash: u64) -> usize {
        (hash as usize) & (NUM_SHARDS - 1)
    }

    /// 杩斿洖 key 鎵€鍦ㄧ殑鍒嗙墖绱㈠紩锛堜緵 insert_many 鎸夊垎鐗囧垎缁勭敤锛?    #[inline]
    pub fn key_shard_index(&self, key: &[u8]) -> usize {
        let h = hash_key(key);
        self.shard_index(h)
    }

    /// 杩斿洖鍒嗙墖鎬绘暟
    #[inline]
    pub fn num_shards(&self) -> usize {
        NUM_SHARDS
    }

    /// 鏌ユ壘 key 瀵瑰簲鐨勬枃浠跺亸绉?    pub fn get(&self, key: &[u8]) -> Option<u64> {
        let h = hash_key(key);
        let shard = &self.shards[self.shard_index(h)];
        let inner = shard.inner.read();

        for idx in inner.probe(h) {
            let slot = &inner.slots[idx];
            loop {
                if let Some(snap) = slot.read() {
                    match snap.state {
                        STATE_EMPTY => return None,
                        STATE_OCCUPIED if snap.hash == h => {
                            // 闇€瑕侀獙璇?key 鏄惁鍖归厤锛堣В鍐?hash 纰版挒锛?                            // 杩欓噷鍙兘閫氳繃鍥炶皟璇绘枃浠堕獙璇侊紝鍏堣繑鍥?offset
                            // 鐢变笂灞?engine 鍋?key 鏍￠獙
                            return Some(snap.offset);
                        }
                        STATE_OVERFLOW if snap.hash == h => {
                            if let Some(entries) = inner.overflow().get(&h) {
                                // 婧㈠嚭琛ㄤ腑鍙兘鏈夊涓?(key, offset)锛岀敱涓婂眰鏍￠獙
                                // 杩欓噷杩斿洖绗竴涓紝鎴栬€呰繑鍥炵壒娈婃爣璁?                                // 瀹為檯涓婇渶瑕侀亶鍘嗘墍鏈夋潯鐩 engine 楠岃瘉 key
                                // 绠€鍖栵細杩斿洖鏁翠釜婧㈠嚭鏉＄洰鍒楄〃鐨勭涓€涓?                                if let Some((_, off)) = entries.iter().find(|(k, _)| k == key) {
                                    return Some(*off);
                                }
                            }
                            // overflow 涓病鎵惧埌锛岀户缁帰娴?                        }
                        STATE_TOMBSTONE => {}
                        _ => {}
                    }
                    break;
                }
                // seqlock 鍐欏叆涓紝閲嶈瘯
            }
        }
        None
    }

    /// 绾挎€ф壂鎻忔墍鏈夊垎鐗囨Ы浣嶏紝鏀堕泦鎵€鏈?OCCUPIED + OVERFLOW 鐨?offset
    /// 姣?live_keys + per-key get() 蹇緱澶氾紙椤哄簭鍐呭瓨璁块棶 vs 闅忔満鍝堝笇鏌ユ壘锛?    pub fn collect_all_offsets(&self) -> Vec<u64> {
        let mut offsets = Vec::new();
        for shard in &self.shards {
            let inner = shard.inner.read();
            // 1. 绾挎€ф壂鎻忔墍鏈夋Ы浣?            for slot in inner.slots.iter() {
                if let Some(snap) = slot.read() {
                    if snap.state == STATE_OCCUPIED {
                        offsets.push(snap.offset);
                    }
                }
            }
            // 2. 鏀堕泦 overflow 琛ㄤ腑鐨?offset
            let overflow = inner.overflow();
            for entries in overflow.values() {
                for (_, off) in entries {
                    offsets.push(*off);
                }
            }
        }
        offsets
    }

    /// 鎻掑叆鎴栨浛鎹?key 鈫?offset 鏄犲皠
    /// `key_verifier`: 缁欏畾鍋忕Щ锛屼粠鏂囦欢璇诲彇璇ュ亸绉诲鐨?key 鐢ㄤ簬纰版挒鏍￠獙
    ///   杩斿洖 None 琛ㄧず鍋忕Щ澶勮褰曞凡澶辨晥锛堝彲瀹夊叏瑕嗙洊锛?    pub fn replace<F>(&self, key: &[u8], offset: u64, key_verifier: F) -> ReplaceResult
    where
        F: Fn(u64) -> Option<Vec<u8>>,
    {
        let h = hash_key(key);
        let shard = &self.shards[self.shard_index(h)];
        let result = {
            let inner = shard.inner.read();
            Self::replace_attempt(&inner, key, h, offset, &key_verifier)
        };

        match result {
            ReplaceResult::NeedGrow => {
                // 鎵╁鍚庨噸璇?                {
                    let mut inner = shard.inner.write();
                    Self::grow(&mut inner);
                }
                let inner = shard.inner.read();
                Self::replace_attempt(&inner, key, h, offset, &key_verifier)
            }
            other => other,
        }
    }

    /// 鎵归噺鎻掑叆锛氭寜 shard 鍒嗙粍锛屾瘡涓?shard 鍙幏鍙栦竴娆￠攣
    /// `items`: (key, offset) 瀵?    /// `key_verifier`: 缁欏畾鍋忕Щ锛屼粠鏂囦欢璇诲彇璇ュ亸绉诲鐨?key
    /// 杩斿洖: Vec<(鍘熷绱㈠紩, ReplaceResult)>
    pub fn replace_batch<F>(
        &self,
        items: &[(&[u8], u64)],
        key_verifier: F,
    ) -> Vec<(usize, ReplaceResult)>
    where
        F: Fn(u64) -> Option<Vec<u8>> + Copy,
    {
        if items.is_empty() {
            return Vec::new();
        }

        // 棰勮绠楁墍鏈?hash
        let hashes: Vec<u64> = items.iter().map(|(key, _)| hash_key(key)).collect();

        // 鎸?shard 鍒嗙粍
        let mut shard_groups: Vec<Vec<usize>> = vec![Vec::new(); NUM_SHARDS];
        for (i, h) in hashes.iter().enumerate() {
            let shard_id = self.shard_index(*h);
            shard_groups[shard_id].push(i);
        }

        let mut results = Vec::with_capacity(items.len());

        for (shard_id, indices) in shard_groups.iter().enumerate() {
            if indices.is_empty() {
                continue;
            }
            let shard = &self.shards[shard_id];

            let mut need_retry = Vec::new();
            let mut shard_results = Vec::new();

            {
                let inner = shard.inner.read();
                for &i in indices {
                    let (key, offset) = items[i];
                    let h = hashes[i];
                    let result = Self::replace_attempt(&inner, key, h, offset, &key_verifier);
                    match result {
                        ReplaceResult::NeedGrow => {
                            need_retry.push(i);
                        }
                        other => {
                            shard_results.push((i, other));
                        }
                    }
                }
            }

            if !need_retry.is_empty() {
                let mut inner = shard.inner.write();
                Self::grow(&mut inner);
                let inner = shard.inner.read();
                for &i in &need_retry {
                    let (key, offset) = items[i];
                    let h = hashes[i];
                    let result = Self::replace_attempt(&inner, key, h, offset, &key_verifier);
                    shard_results.push((i, result));
                }
            }

            results.extend(shard_results);
        }

        results
    }

    /// 閬嶅巻鎵€鏈?OCCUPIED 鏉＄洰锛岃皟鐢ㄥ洖璋冨嚱鏁?    pub fn for_each_entry<F>(&self, mut callback: F)
    where
        F: FnMut(&[u8], u64),
    {
        for shard in self.shards.iter() {
            let inner = shard.inner.read();
            for slot in inner.slots.iter() {
                let snap = loop {
                    if let Some(s) = slot.read() {
                        break s;
                    }
                    std::hint::spin_loop();
                };
                if snap.state == STATE_OCCUPIED {
                    // 娉ㄦ剰锛氳繖閲屾棤娉曠洿鎺ヨ幏鍙?key锛屽彧鑳借幏鍙?offset
                    // 璋冪敤鏂归渶瑕侀€氳繃 offset 璇诲彇 key
                    callback(&[], snap.offset);
                }
            }
        }
    }

    fn replace_attempt<F>(
        inner: &ShardInner,
        key: &[u8],
        hash: u64,
        offset: u64,
        key_verifier: &F,
    ) -> ReplaceResult
    where
        F: Fn(u64) -> Option<Vec<u8>>,
    {
        let h = h2(hash);
        let mut first_tombstone: Option<usize> = None;
        let mut first_empty: Option<usize> = None;

        for idx in inner.probe(hash) {
            let slot = &inner.slots[idx];
            let snap = loop {
                if let Some(s) = slot.read() {
                    break s;
                }
                std::hint::spin_loop();
            };

            match snap.state {
                STATE_EMPTY => {
                    if first_empty.is_none() {
                        first_empty = Some(idx);
                    }
                    break;
                }
                STATE_TOMBSTONE => {
                    if first_tombstone.is_none() {
                        first_tombstone = Some(idx);
                    }
                }
                STATE_OCCUPIED if snap.hash == hash => {
                    // Swiss Table 椋庢牸锛氬厛姣旇緝 h2锛? 瀛楄妭锛夛紝蹇€熸帓闄?                    if snap.h2 != h {
                        // h2 涓嶅尮閰嶏紝hash 纰版挒 鈫?杩佺Щ鍒?overflow
                        let existing_entry =
                            (key_verifier(snap.offset).unwrap_or_default(), snap.offset);
                        let new_entry = (key.to_vec(), offset);
                        let orig = slot.acquire_write();
                        slot.state.store(STATE_OVERFLOW, Ordering::Relaxed);
                        slot.hash.store(hash, Ordering::Relaxed);
                        slot.release_write(orig);
                        inner
                            .overflow_mut()
                            .insert(hash, vec![existing_entry, new_entry]);
                        return ReplaceResult::Inserted;
                    }
                    // h2 鍖归厤锛屽彲鑳芥槸鍚屼竴涓?key锛岃皟鐢?key_verifier 纭
                    match key_verifier(snap.offset) {
                        Some(existing_key) if existing_key == key => {
                            let orig = slot.acquire_write();
                            slot.hash.store(hash, Ordering::Relaxed);
                            slot.h2.store(h, Ordering::Relaxed);
                            slot.offset.store(offset, Ordering::Relaxed);
                            slot.release_write(orig);
                            return ReplaceResult::Replaced(snap.offset);
                        }
                        Some(_) => {
                            // key 涓嶅悓浣?h2 纰版挒锛堟瀬缃曡锛夛紝杩佺Щ鍒?overflow
                            let existing_entry =
                                (key_verifier(snap.offset).unwrap_or_default(), snap.offset);
                            let new_entry = (key.to_vec(), offset);
                            let orig = slot.acquire_write();
                            slot.state.store(STATE_OVERFLOW, Ordering::Relaxed);
                            slot.hash.store(hash, Ordering::Relaxed);
                            slot.release_write(orig);
                            inner
                                .overflow_mut()
                                .insert(hash, vec![existing_entry, new_entry]);
                            return ReplaceResult::Inserted;
                        }
                        None => {
                            let orig = slot.acquire_write();
                            slot.state.store(STATE_OCCUPIED, Ordering::Relaxed);
                            slot.hash.store(hash, Ordering::Relaxed);
                            slot.h2.store(h, Ordering::Relaxed);
                            slot.offset.store(offset, Ordering::Relaxed);
                            slot.release_write(orig);
                            return ReplaceResult::Replaced(snap.offset);
                        }
                    }
                }
                STATE_OVERFLOW if snap.hash == hash => {
                    if let Some(entries) = inner.overflow_mut().get_mut(&hash) {
                        if let Some(entry) = entries.iter_mut().find(|(k, _)| k == key) {
                            let old = entry.1;
                            entry.1 = offset;
                            return ReplaceResult::Replaced(old);
                        } else {
                            entries.push((key.to_vec(), offset));
                            return ReplaceResult::Inserted;
                        }
                    }
                }
                _ => {}
            }
        }

        let target = first_tombstone.or(first_empty);
        if let Some(idx) = target {
            let slot = &inner.slots[idx];
            let orig = slot.acquire_write();
            slot.state.store(STATE_OCCUPIED, Ordering::Relaxed);
            slot.hash.store(hash, Ordering::Relaxed);
            slot.h2.store(h, Ordering::Relaxed);
            slot.offset.store(offset, Ordering::Relaxed);
            slot.release_write(orig);
            ReplaceResult::Inserted
        } else {
            ReplaceResult::NeedGrow
        }
    }

    /// 鎵╁锛氱炕鍊嶆Ы浣嶆暟缁勶紝閲嶆柊鏁ｅ竷鎵€鏈夋潯鐩?    fn grow(inner: &mut ShardInner) {
        let new_capacity = inner.capacity * 2;
        let new_slots: Vec<Slot> = (0..new_capacity).map(|_| Slot::new()).collect();
        let new_mask = new_capacity - 1;

        // 閲嶆柊鏁ｅ竷 OCCUPIED 鍜?overflow 鏉＄洰
        let mut new_overflow: HashMap<u64, Vec<(Vec<u8>, u64)>> = HashMap::new();

        for slot in inner.slots.iter() {
            let snap = loop {
                if let Some(s) = slot.read() {
                    break s;
                }
                std::hint::spin_loop();
            };

            if snap.state == STATE_OCCUPIED || snap.state == STATE_OVERFLOW {
                let start = snap.hash as usize & new_mask;
                let mut placed = false;
                for i in 0..new_capacity {
                    let idx = (start + i) & new_mask;
                    let new_slot = &new_slots[idx];
                    let s = new_slot.seq.load(Ordering::Relaxed);
                    if s == 0 && new_slot.state.load(Ordering::Relaxed) == STATE_EMPTY {
                        new_slot.state.store(snap.state, Ordering::Relaxed);
                        new_slot.hash.store(snap.hash, Ordering::Relaxed);
                        new_slot.h2.store(snap.h2, Ordering::Relaxed);
                        new_slot.offset.store(snap.offset, Ordering::Relaxed);
                        placed = true;
                        break;
                    }
                }
                if !placed {
                    // 鏂拌〃涔熸弧浜嗭紙涓嶅簲璇ュ彂鐢燂級锛屾斁鍏?overflow
                    new_overflow
                        .entry(snap.hash)
                        .or_default()
                        .push((Vec::new(), snap.offset));
                }
            }
        }

        // 鍚堝苟鏃?overflow
        for (h, entries) in inner.overflow_mut().drain() {
            new_overflow.entry(h).or_default().extend(entries);
        }

        inner.slots = new_slots.into_boxed_slice();
        inner.capacity = new_capacity;
        inner.tombstones = 0;
        inner.overflow = parking_lot::Mutex::new(new_overflow);
    }

    /// 鍒犻櫎 key锛岃繑鍥炴棫鍋忕Щ锛堝鏋滃瓨鍦級
    pub fn remove<F>(&self, key: &[u8], key_verifier: F) -> Option<u64>
    where
        F: Fn(u64) -> bool,
    {
        let h = hash_key(key);
        let shard = &self.shards[self.shard_index(h)];
        let inner = shard.inner.read();

        for idx in inner.probe(h) {
            let slot = &inner.slots[idx];
            let snap = loop {
                if let Some(s) = slot.read() {
                    break s;
                }
                std::hint::spin_loop();
            };

            match snap.state {
                STATE_EMPTY => return None,
                STATE_OCCUPIED if snap.hash == h => {
                    // 浣跨敤 key_verifier 鏍￠獙
                    if !key_verifier(snap.offset) {
                        continue;
                    }
                    let orig = slot.acquire_write();
                    slot.state.store(STATE_TOMBSTONE, Ordering::Relaxed);
                    slot.release_write(orig);
                    return Some(snap.offset);
                }
                STATE_OVERFLOW if snap.hash == h => {
                    let mut overflow = inner.overflow_mut();
                    if let Some(entries) = overflow.get_mut(&h) {
                        if let Some(pos) = entries.iter().position(|(k, _)| k == key) {
                            let old = entries[pos].1;
                            entries.remove(pos);
                            // 鏀硅繘锛氬綋 overflow 鍙墿 0 鎴?1 鏉＄洰鏃堕€€鍖栧洖 OCCUPIED/EMPTY
                            if entries.is_empty() {
                                overflow.remove(&h);
                                let orig = slot.acquire_write();
                                slot.state.store(STATE_TOMBSTONE, Ordering::Relaxed);
                                slot.release_write(orig);
                            } else if entries.len() == 1 {
                                let (_, off) = entries[0];
                                overflow.remove(&h);
                                let orig = slot.acquire_write();
                                slot.state.store(STATE_OCCUPIED, Ordering::Relaxed);
                                slot.offset.store(off, Ordering::Relaxed);
                                slot.release_write(orig);
                            }
                            return Some(old);
                        }
                    }
                    // overflow 涓病鎵惧埌锛岀户缁帰娴?                }
                _ => {} // hash 涓嶅尮閰嶆垨 TOMBSTONE锛岀户缁?            }
        }
        None
    }

    /// 閬嶅巻鎵€鏈夊瓨娲绘潯鐩紙鐢ㄤ簬 scan / compact锛?    pub fn iter_entries(&self) -> Vec<(Vec<u8>, u64)> {
        // 闇€瑕佷笂灞?engine 閫氳繃 key_verifier 鎻愪緵瀹為檯鐨?key
        // 杩欓噷杩斿洖鎵€鏈?(hash, offset) 瀵?        let mut entries = Vec::new();
        for shard in &self.shards {
            let inner = shard.inner.read();
            for slot in inner.slots.iter() {
                if let Some(snap) = slot.read() {
                    if snap.state == STATE_OCCUPIED {
                        entries.push((snap.hash, snap.offset));
                    }
                }
            }
            // overflow 鏉＄洰
            for (h, vec) in inner.overflow().iter() {
                for (_, off) in vec {
                    entries.push((*h, *off));
                }
            }
        }
        // 娉ㄦ剰锛氳繑鍥炵殑鏄?(hash, offset)锛宔ngine 闇€瑕佷粠鏂囦欢璇诲彇 key
        // 杩欐槸涓€涓畝鍖栵紝瀹屾暣瀹炵幇闇€瑕佸洖璋?        Vec::new() // 鐢?engine 灞傚疄鐜?iter
    }

    /// 杩斿洖鎬昏褰曟暟锛堣繎浼煎€硷紝涓嶅惈 tombstone锛?    pub fn len(&self) -> usize {
        let mut count = 0;
        for shard in &self.shards {
            let inner = shard.inner.read();
            for slot in inner.slots.iter() {
                if let Some(snap) = slot.read() {
                    if snap.state == STATE_OCCUPIED {
                        count += 1;
                    }
                }
            }
            for entries in inner.overflow().values() {
                count += entries.len();
            }
        }
        count
    }

    /// 娓呯┖绱㈠紩
    pub fn clear(&self) {
        for shard in &self.shards {
            let mut inner = shard.inner.write();
            *inner = ShardInner::new(INITIAL_CAPACITY);
        }
    }
}

// 鈹€鈹€ 鐩存帴鏁扮粍绱㈠紩锛堣繛缁嚜澧?i64 涓婚敭涓撶敤锛夆攢鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

/// 绌烘Ы浣嶆爣璁?const DIRECT_EMPTY: u64 = u64::MAX;

/// 鐩存帴鏁扮粍绱㈠紩 鈥?O(1) 鐐规煡锛屾棤鍝堝笇寮€閿€
///
/// 閫傜敤浜庤繛缁嚜澧?i64 涓婚敭锛?, 1, 2, ...锛夈€?/// key 浣滀负 Vec 涓嬫爣鐩存帴瀹氫綅 offset锛屾瘮鍝堝笇琛ㄥ揩 ~4x銆?pub struct DirectIndex {
    offsets: Vec<AtomicU64>,
    next_key: AtomicU64,
}

impl std::fmt::Debug for DirectIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DirectIndex")
            .field("capacity", &self.offsets.len())
            .field("next_key", &self.next_key.load(Ordering::Relaxed))
            .finish()
    }
}

impl DirectIndex {
    pub fn with_capacity(cap: usize) -> Self {
        let mut v = Vec::with_capacity(cap);
        for _ in 0..cap {
            v.push(AtomicU64::new(DIRECT_EMPTY));
        }
        Self {
            offsets: v,
            next_key: AtomicU64::new(0),
        }
    }

    /// O(1) 鐐规煡锛歬ey 浣滀负涓嬫爣鐩存帴璇诲彇 offset
    #[inline]
    pub fn get(&self, key: i64) -> Option<u64> {
        let idx = key as usize;
        if idx >= self.offsets.len() {
            return None;
        }
        let off = self.offsets[idx].load(Ordering::Acquire);
        if off == DIRECT_EMPTY {
            None
        } else {
            Some(off)
        }
    }

    /// 杩藉姞鎻掑叆锛歬ey 鐢卞唴閮ㄨ嚜澧炲垎閰嶏紝杩斿洖鍒嗛厤鐨?key
    #[inline]
    pub fn append(&self, offset: u64) -> i64 {
        let key = self.next_key.fetch_add(1, Ordering::AcqRel);
        let idx = key as usize;
        if idx < self.offsets.len() {
            self.offsets[idx].store(offset, Ordering::Release);
        }
        key as i64
    }

    /// 棰勫垎閰嶅埌鎸囧畾 key锛岀劧鍚庤缃?offset
    /// 鍚屾椂鎺ㄨ繘 next_key锛堢‘淇?collect_offsets 鑳芥壂鎻忓埌锛?    #[inline]
    pub fn set(&self, key: i64, offset: u64) {
        let idx = key as usize;
        if idx < self.offsets.len() {
            self.offsets[idx].store(offset, Ordering::Release);
        }
        // 鎺ㄨ繘 next_key 鍒?key+1锛圕AS 纭繚鍙涓嶅噺锛?        let new_next = (key + 1) as u64;
        loop {
            let cur = self.next_key.load(Ordering::Acquire);
            if new_next <= cur {
                break;
            }
            if self
                .next_key
                .compare_exchange_weak(cur, new_next, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                break;
            }
        }
    }

    /// 杞垹闄わ細鏍囪涓?DIRECT_EMPTY
    #[inline]
    pub fn mark_removed(&self, key: i64) {
        let idx = key as usize;
        if idx < self.offsets.len() {
            self.offsets[idx].store(DIRECT_EMPTY, Ordering::Release);
        }
    }

    /// 绾挎€ф壂鎻忔敹闆嗘墍鏈夊瓨娲?offset锛堝凡鎸?key 鎺掑簭锛屾棤闇€棰濆 sort锛?    /// 姣?hash index 鐨?collect_all_offsets 蹇緱澶氾細椤哄簭鍐呭瓨璁块棶锛屾棤 seqlock 寮€閿€
    #[inline]
    pub fn collect_offsets(&self) -> Vec<u64> {
        let max_key = self.next_key.load(Ordering::Acquire) as usize;
        let cap = max_key.min(self.offsets.len());
        let mut offsets = Vec::with_capacity(cap);
        for i in 0..cap {
            let off = self.offsets[i].load(Ordering::Acquire);
            if off != DIRECT_EMPTY {
                offsets.push(off);
            }
        }
        offsets
    }

    /// 杩斿洖宸插垎閰嶇殑鏈€澶?key锛?1 = next_key锛?    #[inline]
    pub fn max_key(&self) -> i64 {
        self.next_key.load(Ordering::Acquire) as i64
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn test_hash_distribution() {
        // 纭繚 wyhash 瀵圭粨鏋勫寲 key 鏈夎壇濂藉垎甯?        let mut hashes = std::collections::HashSet::new();
        for i in 0..10000u64 {
            let key = format!("stress-key-{:08}", i);
            let h = hash_key(key.as_bytes());
            hashes.insert(h);
        }
        // 10000 涓?key 鐨?hash 搴旇鍑犱箮涓嶇鎾?        assert!(hashes.len() > 9990, "too many hash collisions");
    }

    #[test]
    fn test_basic_insert_get() {
        let index = Index::new();
        let key = b"test_key";
        let h = hash_key(key);

        // 鐩存帴鎿嶄綔 shard
        let shard_idx = (h as usize) & (NUM_SHARDS - 1);
        let shard = &index.shards[shard_idx];
        let inner = shard.inner.read();

        // 妯℃嫙鎻掑叆锛氭壘鍒扮┖妲藉苟璁剧疆
        for idx in inner.probe(h) {
            let slot = &inner.slots[idx];
            let snap = slot.read().unwrap();
            if snap.state == STATE_EMPTY {
                let orig = slot.acquire_write();
                slot.state.store(STATE_OCCUPIED, Ordering::Relaxed);
                slot.hash.store(h, Ordering::Relaxed);
                slot.offset.store(42, Ordering::Relaxed);
                slot.release_write(orig);
                break;
            }
        }

        // 楠岃瘉璇诲彇
        let offset = index.get(key);
        assert_eq!(offset, Some(42));
    }

    #[test]
    fn test_index_replace() {
        let index = Index::new();
        let key = b"mykey";

        // 绗竴娆℃彃鍏?        let result = index.replace(key, 100, |_| None);
        assert!(matches!(result, ReplaceResult::Inserted));

        // 鏇挎崲
        let result = index.replace(key, 200, |off| {
            if off == 100 {
                Some(b"mykey".to_vec())
            } else {
                None
            }
        });
        assert!(matches!(result, ReplaceResult::Replaced(100)));

        // 楠岃瘉鏂板€?        assert_eq!(index.get(key), Some(200));
    }

    #[test]
    fn test_index_remove() {
        let index = Index::new();
        let key = b"rmkey";

        index.replace(key, 55, |_| None);
        assert_eq!(index.get(key), Some(55));

        let old = index.remove(key, |_v| true);
        assert_eq!(old, Some(55));
        assert_eq!(index.get(key), None);
    }

    // 鈹€鈹€ 鏂板娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_hash_key_consistency() {
        // 鐩稿悓 key 濮嬬粓浜х敓鐩稿悓 hash
        let key = b"consistency-test-key";
        let h1 = hash_key(key);
        let h2 = hash_key(key);
        let h3 = hash_key(key);
        assert_eq!(h1, h2);
        assert_eq!(h2, h3);
    }

    #[test]
    fn test_hash_key_different_keys() {
        // 涓嶅悓 key 浜х敓涓嶅悓 hash锛堥珮姒傜巼锛?        let keys: Vec<Vec<u8>> = (0..1000)
            .map(|i| format!("unique-key-{:06}", i).into_bytes())
            .collect();
        let hashes: std::collections::HashSet<u64> = keys.iter().map(|k| hash_key(k)).collect();
        assert_eq!(
            hashes.len(),
            1000,
            "different keys must produce different hashes"
        );
    }

    #[test]
    fn test_index_clear() {
        let index = Index::new();
        for i in 0..50 {
            let key = format!("clear-key-{:04}", i);
            index.replace(key.as_bytes(), i * 10, |_| None);
        }
        assert!(index.len() > 0);

        index.clear();

        // 鎵€鏈?key 閮藉簲杩斿洖 None
        for i in 0..50 {
            let key = format!("clear-key-{:04}", i);
            assert_eq!(index.get(key.as_bytes()), None);
        }
        assert_eq!(index.len(), 0);
    }

    #[test]
    fn test_index_len() {
        let index = Index::new();
        assert_eq!(index.len(), 0);

        // insert 5 涓?        for i in 0..5 {
            let key = format!("len-key-{}", i);
            index.replace(key.as_bytes(), i * 100, |_| None);
        }
        assert_eq!(index.len(), 5);

        // replace 涓€涓凡瀛樺湪鐨?key锛坙en 涓嶅彉锛?        let key0 = format!("len-key-{}", 0);
        index.replace(key0.as_bytes(), 999, |off| {
            if off == 0 {
                Some(format!("len-key-{}", 0).into_bytes())
            } else {
                None
            }
        });
        assert_eq!(index.len(), 5);

        // remove 涓€涓?        index.remove(b"len-key-1", |_v| true);
        assert_eq!(index.len(), 4);
    }

    #[test]
    fn test_direct_index_append() {
        let di = DirectIndex::with_capacity(200);
        for i in 0..100 {
            let key = di.append(i as u64 * 1000);
            assert_eq!(key, i as i64);
        }
        for i in 0..100 {
            let off = di.get(i);
            assert_eq!(off, Some(i as u64 * 1000));
        }
    }

    #[test]
    fn test_direct_index_set() {
        let di = DirectIndex::with_capacity(100);
        di.set(5, 555);
        di.set(10, 1010);
        di.set(0, 42);

        assert_eq!(di.get(0), Some(42));
        assert_eq!(di.get(5), Some(555));
        assert_eq!(di.get(10), Some(1010));
        // 鏈缃殑妲戒綅杩斿洖 None
        assert_eq!(di.get(1), None);
        assert_eq!(di.get(99), None);
    }

    #[test]
    fn test_direct_index_mark_removed() {
        let di = DirectIndex::with_capacity(100);
        di.set(7, 777);
        assert_eq!(di.get(7), Some(777));

        di.mark_removed(7);
        assert_eq!(di.get(7), None);

        // 鍐嶆璁剧疆搴旀甯稿伐浣?        di.set(7, 888);
        assert_eq!(di.get(7), Some(888));
    }

    #[test]
    fn test_direct_index_collect_offsets() {
        let di = DirectIndex::with_capacity(100);
        // append 10 鏉?        for i in 0..10 {
            di.append(i as u64 * 10);
        }
        // 鍒犻櫎 key 2, 5, 8
        di.mark_removed(2);
        di.mark_removed(5);
        di.mark_removed(8);

        let offsets = di.collect_offsets();
        assert_eq!(offsets.len(), 7);

        // 楠岃瘉鍓╀綑鐨?offset 姝ｇ‘
        let expected: Vec<u64> = [0, 10, 30, 40, 60, 70, 90].to_vec();
        assert_eq!(offsets, expected);
    }

    #[test]
    fn test_direct_index_max_key() {
        let di = DirectIndex::with_capacity(200);
        assert_eq!(di.max_key(), 0);

        di.append(100);
        assert_eq!(di.max_key(), 1);

        di.append(200);
        assert_eq!(di.max_key(), 2);

        // set 鍙互鎺ㄨ繘 max_key
        di.set(10, 1010);
        assert_eq!(di.max_key(), 11);

        // set 鏇村皬鐨?key 涓嶅洖閫€ max_key
        di.set(5, 555);
        assert_eq!(di.max_key(), 11);
    }

    #[test]
    fn test_direct_index_capacity_overflow() {
        // 瀹归噺 5锛宎ppend 10 鏉?        let di = DirectIndex::with_capacity(5);
        let mut keys = Vec::new();
        for i in 0..10 {
            keys.push(di.append(i as u64 * 100));
        }
        // 鍓?5 鏉″彲姝ｅ父鑾峰彇
        for i in 0..5 {
            assert_eq!(di.get(i), Some(i as u64 * 100));
        }
        // 瓒呭嚭瀹归噺鐨勬潯鐩?get 杩斿洖 None锛坕dx >= len锛?        for i in 5..10 {
            assert_eq!(di.get(i), None);
        }
        // 浣?max_key 浠嶆纭拷韪?        assert_eq!(di.max_key(), 10);
        // collect_offsets 鍙繑鍥炲閲忓唴鐨?        let offsets = di.collect_offsets();
        assert_eq!(offsets.len(), 5);
    }

    #[test]
    fn test_index_replace_batch() {
        let index = Index::new();
        let items: Vec<(&[u8], u64)> = (0..50)
            .map(|i| {
                let key = format!("batch-{:04}", i);
                // 鎴戜滑闇€瑕佷繚鎸?key 瀛樻椿锛屾墍浠ョ敤涓€涓笉鍚岀殑绛栫暐
                // 瀹為檯涓?replace_batch 鎺ユ敹 &[(&[u8], u64)]锛宬ey 寮曠敤闇€瑕佸湪璋冪敤鏈熼棿鏈夋晥
                // 杩欓噷鐢?Box 娉勬紡鏉ョ畝鍖栨祴璇?                let boxed: &'static [u8] = Box::leak(key.into_bytes().into_boxed_slice());
                (boxed, i as u64 * 10)
            })
            .collect();

        let results = index.replace_batch(&items, |_| None);
        assert_eq!(results.len(), 50);

        // 鎵€鏈夌粨鏋滃簲涓?Inserted
        for (i, result) in &results {
            assert!(
                matches!(result, ReplaceResult::Inserted),
                "item {} should be Inserted",
                i
            );
        }

        // 楠岃瘉鎵€鏈?key 鍙煡鎵?        for i in 0..50 {
            let key = format!("batch-{:04}", i);
            let off = index.get(key.as_bytes());
            assert_eq!(
                off,
                Some(i as u64 * 10),
                "key batch-{:04} should be findable",
                i
            );
        }
    }

    #[test]
    fn test_index_empty_operations() {
        let index = Index::new();
        assert_eq!(index.len(), 0);
        assert_eq!(index.get(b"nonexistent"), None);
        assert_eq!(index.remove(b"nonexistent", |_v| true), None);
    }

    #[test]
    fn test_index_num_shards() {
        let index = Index::new();
        assert_eq!(index.num_shards(), 64);
    }

    // 鈹€鈹€ 杩藉姞娴嬭瘯 鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€鈹€

    #[test]
    fn test_index_concurrent_read_write() {
        // 1 涓啓绾跨▼ + 澶氫釜璇荤嚎绋嬪苟鍙戣闂紝楠岃瘉 seqlock 鏃犻攣璇昏矾寰勫畨鍏?        let index = Arc::new(Index::new());
        let n = 2000;

        // 鍏堥『搴忓啓鍏?        for i in 0..n {
            let key = format!("conc-{:06}", i);
            index.replace(key.as_bytes(), i as u64, |_| None);
        }

        let barrier = Arc::new(std::sync::Barrier::new(5));
        let mut handles = Vec::new();

        // 4 涓绾跨▼
        for _ in 0..4 {
            let idx = Arc::clone(&index);
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                b.wait();
                for i in 0..n {
                    let key = format!("conc-{:06}", i);
                    let _ = idx.get(key.as_bytes());
                }
            }));
        }

        // 1 涓啓绾跨▼锛堜慨鏀逛笉鍚?key 鐨?offset锛?        {
            let idx = Arc::clone(&index);
            let b = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                b.wait();
                for i in (0..n).step_by(3) {
                    let key = format!("conc-{:06}", i);
                    idx.replace(key.as_bytes(), i as u64 + 999999, |off| {
                        if off == i as u64 {
                            Some(key.as_bytes().to_vec())
                        } else {
                            None
                        }
                    });
                }
            }));
        }

        for h in handles {
            h.join().expect("thread panicked");
        }

        // 鍐欑嚎绋嬩慨鏀圭殑 key 搴旇鏈夋柊 offset
        for i in (0..n).step_by(3) {
            let key = format!("conc-{:06}", i);
            let val = index.get(key.as_bytes());
            assert!(val.is_some(), "key conc-{:06} should exist", i);
        }
    }

    #[test]
    fn test_index_many_keys_stress() {
        // 10000 涓?key 鎻掑叆骞跺叏閮ㄥ彲鏌?        let index = Index::new();
        let n = 10000;

        for i in 0..n {
            let key = format!("stress-key-{:08}", i);
            let result = index.replace(key.as_bytes(), i as u64, |_| None);
            assert!(matches!(result, ReplaceResult::Inserted));
        }

        assert_eq!(index.len(), n);

        // 鍏ㄩ儴鍙煡
        for i in 0..n {
            let key = format!("stress-key-{:08}", i);
            assert_eq!(index.get(key.as_bytes()), Some(i as u64));
        }

        // 鍒犻櫎涓€鍗?        for i in (0..n).step_by(2) {
            let key = format!("stress-key-{:08}", i);
            index.remove(key.as_bytes(), |_v| true);
        }
        assert_eq!(index.len(), n / 2);

        // 鍒犻櫎鐨勪笉鍙煡锛屼繚鐣欑殑鍙煡
        for i in 0..n {
            let key = format!("stress-key-{:08}", i);
            if i % 2 == 0 {
                assert_eq!(index.get(key.as_bytes()), None);
            } else {
                assert_eq!(index.get(key.as_bytes()), Some(i as u64));
            }
        }
    }

    #[test]
    fn test_index_duplicate_key_overwrite() {
        // 鍚屼竴涓?key 澶氭鎻掑叆锛屽簲璇ヨ鐩栵紝len 濮嬬粓涓?1
        let index = Index::new();
        let key = b"dup-key";

        index.replace(key, 10, |_| None);
        assert_eq!(index.len(), 1);

        // 鍚庣画 replace 鐢ㄦ纭殑 key_verifier
        for new_offset in [20, 30, 40, 50] {
            let prev = new_offset - 10;
            let result = index.replace(key, new_offset, |off| {
                if off == prev {
                    Some(b"dup-key".to_vec())
                } else {
                    None
                }
            });
            assert!(matches!(result, ReplaceResult::Replaced(_)));
        }

        assert_eq!(index.len(), 1);
        assert_eq!(index.get(key), Some(50));
    }

    #[test]
    fn test_index_nonexistent_key() {
        // 鍚勭涓嶅瓨鍦ㄧ殑 key 鏌ヨ鍧囪繑鍥?None
        let index = Index::new();
        // 鍏堟彃鍏ヤ竴浜?key
        for i in 0..100 {
            let key = format!("existing-{}", i);
            index.replace(key.as_bytes(), i as u64, |_| None);
        }

        // 鏌ヨ涓嶅瓨鍦ㄧ殑 key
        assert_eq!(index.get(b"no-such-key"), None);
        assert_eq!(index.get(b""), None);
        assert_eq!(index.get(b"a"), None);
        assert_eq!(index.get(b"xxxxxxxxxxxxxxxxxxxxxxxxxxxx"), None);
        for i in 0..100 {
            let key = format!("nonexistent-{}", i);
            assert_eq!(index.get(key.as_bytes()), None);
        }
    }

    #[test]
    fn test_index_empty_remove() {
        // 绌虹储寮曚笂鐨?remove 鎿嶄綔
        let index = Index::new();
        assert_eq!(index.remove(b"anything", |_v| true), None);
        assert_eq!(index.remove(b"", |_v| true), None);
        assert_eq!(index.len(), 0);
        // remove 涓嶅奖鍝嶅悗缁彃鍏?        index.replace(b"after-remove", 42, |_| None);
        assert_eq!(index.get(b"after-remove"), Some(42));
    }

    #[test]
    fn test_index_reinsert_after_remove() {
        // 鍒犻櫎鍚庨噸鏂版彃鍏ョ浉鍚?key
        let index = Index::new();
        let key = b"reinsert";

        index.replace(key, 100, |_| None);
        assert_eq!(index.get(key), Some(100));

        index.remove(key, |_v| true);
        assert_eq!(index.get(key), None);

        // 閲嶆柊鎻掑叆
        let result = index.replace(key, 200, |_| None);
        assert!(matches!(result, ReplaceResult::Inserted));
        assert_eq!(index.get(key), Some(200));
        assert_eq!(index.len(), 1);
    }

    #[test]
    fn test_index_collect_all_offsets() {
        let index = Index::new();
        let mut expected_offsets = Vec::new();

        for i in 0..200 {
            let key = format!("collect-{:04}", i);
            let offset = i as u64 * 10;
            index.replace(key.as_bytes(), offset, |_| None);
            expected_offsets.push(offset);
        }

        let mut collected = index.collect_all_offsets();
        collected.sort_unstable();
        expected_offsets.sort_unstable();

        assert_eq!(collected, expected_offsets);

        // 鍒犻櫎涓€浜涘悗鍐嶉獙璇?        index.remove(b"collect-0000", |_v| true);
        index.remove(b"collect-0050", |_v| true);
        index.remove(b"collect-0199", |_v| true);

        let mut collected2 = index.collect_all_offsets();
        collected2.sort_unstable();
        assert_eq!(collected2.len(), 197);
        assert!(!collected2.contains(&0));
        assert!(!collected2.contains(&500));
        assert!(!collected2.contains(&1990));
    }

    #[test]
    fn test_index_len_after_various_ops() {
        let index = Index::new();
        assert_eq!(index.len(), 0);

        // 鎵归噺鎻掑叆
        for i in 0..20 {
            let key = format!("varlen-{:04}", i);
            index.replace(key.as_bytes(), i as u64, |_| None);
        }
        assert_eq!(index.len(), 20);

        // 鍒犻櫎 5 涓?        for i in [0, 5, 10, 15, 19] {
            let key = format!("varlen-{:04}", i);
            index.remove(key.as_bytes(), |_v| true);
        }
        assert_eq!(index.len(), 15);

        // 閲嶆柊鎻掑叆宸插垹闄ょ殑锛堜笉澧炲姞 count锛屽洜涓烘湰鏉ュ氨鏄柊鎻掑叆锛?        for i in [0, 5, 10] {
            let key = format!("varlen-{:04}", i);
            index.replace(key.as_bytes(), i as u64 + 1000, |_| None);
        }
        assert_eq!(index.len(), 18);

        // clear 鍚庝负 0
        index.clear();
        assert_eq!(index.len(), 0);
    }

    #[test]
    fn test_index_batch_insert_performance_semantics() {
        // replace_batch 鍩烘湰璇箟楠岃瘉
        let index = Index::new();
        let keys: Vec<Vec<u8>> = (0..100)
            .map(|i| format!("perf-{:04}", i).into_bytes())
            .collect();
        let items: Vec<(&[u8], u64)> = keys.iter().map(|k| (k.as_slice(), 0u64)).collect();

        // 鍏ㄩ儴璁剧疆 offset 涓?0
        let results = index.replace_batch(&items, |_| None);
        assert_eq!(results.len(), 100);
        for (_, r) in &results {
            assert!(matches!(r, ReplaceResult::Inserted));
        }

        // 閲嶆柊 batch 璁剧疆涓嶅悓 offset
        let items2: Vec<(&[u8], u64)> = keys
            .iter()
            .enumerate()
            .map(|(i, k)| (k.as_slice(), i as u64 * 100))
            .collect();
        let _results2 = index.replace_batch(&items2, |off| {
            // key_verifier: offset 0 瀵瑰簲鐨?key 闇€瑕佽璇嗗埆
            // 鐢变簬鎴戜滑涓嶇煡閬撳叿浣撳摢涓?key 鍦ㄥ摢涓?offset锛岃繖閲岀敤绠€鍗曠殑 None
            // 杩欏彲鑳藉鑷?overflow 琛屼负锛屼絾涓嶅奖鍝嶆祴璇曟纭€?            if off == 0 {
                Some(b"dummy".to_vec())
            } else {
                None
            }
        });

        // 鎵€鏈?key 搴斿彲鏌?        for i in 0..100 {
            let key = format!("perf-{:04}", i);
            // get 杩斿洖鏌愪釜 offset锛堝彲鑳芥槸鏃х殑 0 鎴栨柊鐨?i*100锛?            let val = index.get(key.as_bytes());
            assert!(val.is_some(), "key {} should exist", key);
        }
    }

    #[test]
    fn test_direct_index_set_overwrite() {
        // DirectIndex set 瑕嗙洊宸叉湁鍊?        let di = DirectIndex::with_capacity(50);
        di.set(5, 100);
        assert_eq!(di.get(5), Some(100));

        di.set(5, 200);
        assert_eq!(di.get(5), Some(200));

        di.set(5, 300);
        assert_eq!(di.get(5), Some(300));

        assert_eq!(di.max_key(), 6);
    }

    #[test]
    fn test_direct_index_get_out_of_bounds() {
        // 瓒呭嚭瀹归噺鑼冨洿鐨?get 杩斿洖 None
        let di = DirectIndex::with_capacity(10);
        assert_eq!(di.get(0), None);
        assert_eq!(di.get(9), None);
        assert_eq!(di.get(10), None);
        assert_eq!(di.get(100), None);
        assert_eq!(di.get(i64::MAX), None);
    }

    #[test]
    fn test_direct_index_set_beyond_capacity() {
        // set 瓒呭嚭瀹归噺瀹夊叏澶勭悊
        let di = DirectIndex::with_capacity(5);
        di.set(100, 999);
        // 瓒呭嚭瀹归噺锛屼笉浼?panic锛屼絾 get 杩斿洖 None
        assert_eq!(di.get(100), None);
        // max_key 浠嶇劧鎺ㄨ繘
        assert_eq!(di.max_key(), 101);
    }

    #[test]
    fn test_direct_index_mark_removed_nonexistent() {
        // 鍒犻櫎涓嶅瓨鍦ㄧ殑 key 涓嶅簲 panic
        let di = DirectIndex::with_capacity(10);
        di.mark_removed(0);
        di.mark_removed(99);
        di.mark_removed(i64::MAX);
    }

    #[test]
    fn test_direct_index_collect_offsets_empty() {
        // 绌?DirectIndex 鐨?collect_offsets
        let di = DirectIndex::with_capacity(100);
        let offsets = di.collect_offsets();
        assert!(offsets.is_empty());
    }

    #[test]
    fn test_direct_index_collect_offsets_all_marked_removed() {
        // 鎵€鏈夋潯鐩爣璁板垹闄ゅ悗 collect_offsets 涓虹┖
        let di = DirectIndex::with_capacity(100);
        for i in 0..10 {
            di.append(i as u64 * 10);
        }
        for i in 0..10 {
            di.mark_removed(i);
        }
        let offsets = di.collect_offsets();
        assert!(offsets.is_empty());
    }

    #[test]
    fn test_direct_index_many_keys() {
        // 澶ч噺 key 鎿嶄綔
        let n = 5000;
        let di = DirectIndex::with_capacity(n);

        for i in 0..n {
            let key = di.append(i as u64);
            assert_eq!(key, i as i64);
        }

        assert_eq!(di.max_key() as usize, n);

        for i in 0..n {
            assert_eq!(di.get(i as i64), Some(i as u64));
        }

        // 鍒犻櫎鍋舵暟 key
        for i in (0..n).step_by(2) {
            di.mark_removed(i as i64);
        }

        let offsets = di.collect_offsets();
        assert_eq!(offsets.len(), n / 2);

        // 濂囨暟 key 浠嶅湪
        for i in (1..n).step_by(2) {
            assert_eq!(di.get(i as i64), Some(i as u64));
        }
        // 鍋舵暟 key 宸插垹
        for i in (0..n).step_by(2) {
            assert_eq!(di.get(i as i64), None);
        }
    }

    #[test]
    fn test_hash_key_edge_cases() {
        // 鍚勭闀垮害鐨?key 涓?panic
        let _ = hash_key(b"");
        let _ = hash_key(b"a");
        let _ = hash_key(b"ab");
        let _ = hash_key(b"abcd");
        let _ = hash_key(b"abcdefgh"); // 8 bytes
        let _ = hash_key(b"abcdefghijklmnop"); // 16 bytes
        let _ = hash_key(b"abcdefghijklmnopqrstuvwx"); // 24 bytes

        // 闀?key
        let long_key = vec![0xABu8; 1024];
        let _ = hash_key(&long_key);

        // 鍏ㄩ浂 key
        let _ = hash_key(&[0u8; 64]);
        // 鍏?0xFF key
        let _ = hash_key(&[0xFFu8; 64]);
    }

    #[test]
    fn test_index_key_shard_index_distribution() {
        // key_shard_index 搴旇杩斿洖 [0, NUM_SHARDS) 鑼冨洿鍐呯殑鍊?        let index = Index::new();
        let mut shard_counts = vec![0usize; index.num_shards()];

        for i in 0..10000 {
            let key = format!("shard-dist-{:08}", i);
            let si = index.key_shard_index(key.as_bytes());
            assert!(si < index.num_shards());
            shard_counts[si] += 1;
        }

        // 楠岃瘉鍒嗗竷鍩烘湰鍧囧寑锛堟瘡涓?shard 鑷冲皯鏈?key锛?        for (i, &count) in shard_counts.iter().enumerate() {
            assert!(count > 0, "shard {} got 0 keys, distribution is broken", i);
        }
    }
}
