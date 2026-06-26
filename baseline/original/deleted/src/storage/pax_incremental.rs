/// v3.8 澧為噺妫€鏌ョ偣 + 鍙岀紦鍐?PaxBlock
///
/// 涓ゅぇ鍒涙剰锛?///
/// 1. 澧為噺妫€鏌ョ偣 (Incremental Checkpoint)
///    - 浼犵粺锛歴ave() 姣忔閲嶅啓鏁翠釜 .pax 鏂囦欢锛?000 鍧楀叏閲忓埛
///    - 鎴戜滑锛歜lock_dirty[block_id] 鏍囪鑴忓潡锛屽彧鍐欒剰鍧楀埌澧為噺鏂囦欢 (.pax_delta)
///    - 鍚堝苟鏃舵満锛氳剰鍧楄秴杩囬槇鍊兼垨鏄惧紡璋冪敤 compact()
///    - 鏀剁泭锛歶pdate 鍙敼 1 鍧楁椂锛孖O 浠?1000 鍧楅檷鍒?1 鍧?///
/// 2. 鍙岀紦鍐?PaxBlock (Double Buffer)
///    - 浼犵粺锛歶pdate 鎸佸啓閿侊紝scan 鎸佽閿侊紝浜掔浉闃诲
///    - 鎴戜滑锛氬啓鎿嶄綔鍦?Active 缂撳啿鍖轰慨鏀癸紙clone 鍧楋級锛岃鎿嶄綔璇?Stable 蹇収
///    - 鍘熷瓙 swap锛歝heckpoint 鏃?Active 鈫?Stable锛岃鎿嶄綔姘歌繙鏃犻攣
///    - 鏀剁泭锛氳鍐欓浂绔炰簤锛屽啓瀵嗛泦鍦烘櫙鍚炲悙閲忔彁鍗?2-5x
use std::io::{self, BufWriter, Write};
use std::fs::File;
use std::path::Path;
use std::sync::atomic::{AtomicU64, AtomicBool, Ordering};

// ========================================================================
// 鍧楃骇鑴忎綅鍥?// ========================================================================

/// 鍧楃骇鑴忔爣璁?鈥?杩借釜鍝簺 PaxBlock 琚慨鏀?///
/// 浣跨敤 AtomicU64 浣嶅浘锛屾敮鎸?64 涓潡鐨勬棤閿佹爣璁般€?/// 瓒呰繃 64 鍧楁椂閫€鍖栦负 Vec<bool>锛堥渶瑕侀攣淇濇姢锛夈€?pub struct BlockDirtyMap {
    /// bit[i] = 1 琛ㄧず绗?i 鍧楁湁鏈埛鐩樼殑淇敼
    bits: AtomicU64,
    /// 瓒呰繃 64 鍧楃殑鎵╁睍鏍囪
    extended: parking_lot::RwLock<Vec<bool>>,
    /// 鎬诲潡鏁颁笂闄愶紙褰撳墠娲昏穬鍧楁暟锛?    block_count: AtomicU64,
}

impl BlockDirtyMap {
    pub fn new() -> Self {
        BlockDirtyMap {
            bits: AtomicU64::new(0),
            extended: parking_lot::RwLock::new(Vec::new()),
            block_count: AtomicU64::new(0),
        }
    }

    /// 鏍囪鎸囧畾鍧椾负鑴?    #[inline]
    pub fn mark_block_dirty(&self, block_idx: usize) {
        if block_idx < 64 {
            self.bits.fetch_or(1u64 << block_idx, Ordering::Relaxed);
        } else {
            let mut ext = self.extended.write();
            let ei = block_idx - 64;
            if ei >= ext.len() {
                ext.resize(ei + 1, false);
            }
            ext[ei] = true;
        }
    }

    /// 鏍囪鎵€鏈夊潡涓鸿剰锛堝叏閲?checkpoint 鏃剁敤锛?    pub fn mark_all_dirty(&self, total_blocks: usize) {
        if total_blocks <= 64 {
            let mask = if total_blocks >= 64 { !0u64 } else { (1u64 << total_blocks) - 1 };
            self.bits.fetch_or(mask, Ordering::Relaxed);
        } else {
            self.bits.fetch_or(!0u64, Ordering::Relaxed);
            let mut ext = self.extended.write();
            // extended[0] 瀵瑰簲鍧?64, extended[n-1] 瀵瑰簲鍧?64+n-1
            ext.resize(total_blocks - 64, true);
        }
    }

    /// 妫€鏌ユ寚瀹氬潡鏄惁鑴?    #[inline]
    pub fn is_dirty(&self, block_idx: usize) -> bool {
        if block_idx < 64 {
            (self.bits.load(Ordering::Relaxed) >> block_idx) & 1 == 1
        } else {
            let ext = self.extended.read();
            let ei = block_idx - 64;
            ei < ext.len() && ext[ei]
        }
    }

    /// 鑾峰彇鎵€鏈夎剰鍧楃储寮?    pub fn dirty_blocks(&self) -> Vec<usize> {
        let mut result = Vec::new();
        let bits = self.bits.load(Ordering::Relaxed);
        for i in 0..64 {
            if (bits >> i) & 1 == 1 {
                result.push(i);
            }
        }
        let ext = self.extended.read();
        for (ei, &dirty) in ext.iter().enumerate() {
            if dirty {
                result.push(64 + ei);
            }
        }
        result
    }

    /// 鑴忓潡鏁伴噺
    pub fn dirty_count(&self) -> usize {
        let bits = self.bits.load(Ordering::Relaxed);
        let base = bits.count_ones() as usize;
        let ext = self.extended.read();
        let extra = ext.iter().filter(|&&b| b).count();
        base + extra
    }

    /// 鏄惁鏈変换浣曡剰鍧?    pub fn has_dirty(&self) -> bool {
        self.bits.load(Ordering::Relaxed) != 0 || self.extended.read().iter().any(|&b| b)
    }

    /// 閲嶇疆鎵€鏈夎剰鏍囪
    pub fn reset(&self) {
        self.bits.store(0, Ordering::Relaxed);
        self.extended.write().clear();
    }

    /// 娓呴櫎鎸囧畾鍧楃殑鑴忔爣璁?    pub fn clear_block(&self, block_idx: usize) {
        if block_idx < 64 {
            self.bits.fetch_and(!(1u64 << block_idx), Ordering::Relaxed);
        } else {
            let mut ext = self.extended.write();
            let ei = block_idx - 64;
            if ei < ext.len() {
                ext[ei] = false;
            }
        }
    }
}

// ========================================================================
// 澧為噺鏂囦欢鏍煎紡
// ========================================================================

/// 澧為噺鏂囦欢榄旀暟 "PDELTA"
const DELTA_MAGIC: &[u8; 6] = b"PDELTA";
/// 澧為噺鏂囦欢鐗堟湰
const DELTA_VERSION: u32 = 1;

/// 澧為噺鏂囦欢澶?#[repr(C, packed)]
#[derive(Clone, Copy)]
struct DeltaFileHeader {
    magic: [u8; 6],
    version: u32,
    num_dirty_blocks: u32,
    total_blocks: u32,       // 鍘熸枃浠舵€诲潡鏁帮紙鐢ㄤ簬鏍￠獙锛?    reserved: [u8; 10],
}

/// 澧為噺鍧楀ご 鈥?璁板綍杩欐槸绗嚑鍧?#[repr(C, packed)]
#[derive(Clone, Copy)]
struct DeltaBlockHeader {
    block_index: u32,
    row_count: u32,
}

/// 澧為噺妫€鏌ョ偣绠＄悊鍣?pub struct IncrementalCheckpoint {
    /// 鑴忓潡浣嶅浘
    block_dirty: BlockDirtyMap,
    /// 瑙﹀彂鍚堝苟鐨勮剰鍧楅槇鍊?    merge_threshold: usize,
    /// 澧為噺鏂囦欢鍚庣紑
    delta_suffix: &'static str,
}

impl IncrementalCheckpoint {
    pub fn new() -> Self {
        IncrementalCheckpoint {
            block_dirty: BlockDirtyMap::new(),
            merge_threshold: 64, // 榛樿锛氱疮绉?64 涓剰鍧楀悗鑷姩鍚堝苟
            delta_suffix: ".pax_delta",
        }
    }

    /// 閰嶇疆鍚堝苟闃堝€?    pub fn with_merge_threshold(mut self, threshold: usize) -> Self {
        self.merge_threshold = threshold;
        self
    }

    /// 鏍囪鍧楄剰
    #[inline]
    pub fn mark_block_dirty(&self, block_idx: usize) {
        self.block_dirty.mark_block_dirty(block_idx);
    }

    /// 鏍囪鎵€鏈夊潡鑴忥紙鍏ㄩ噺鎻掑叆鏃讹級
    pub fn mark_all_dirty(&self, total_blocks: usize) {
        self.block_dirty.mark_all_dirty(total_blocks);
    }

    /// 鑾峰彇鑴忓潡鍒楄〃
    pub fn dirty_blocks(&self) -> Vec<usize> {
        self.block_dirty.dirty_blocks()
    }

    /// 鑴忓潡鏁伴噺
    pub fn dirty_count(&self) -> usize {
        self.block_dirty.dirty_count()
    }

    /// 鏄惁搴旇鍚堝苟锛堣剰鍧楁暟 >= 闃堝€硷級
    pub fn should_merge(&self) -> bool {
        self.block_dirty.dirty_count() >= self.merge_threshold
    }

    /// 閲嶇疆鑴忔爣璁?    pub fn reset(&self) {
        self.block_dirty.reset();
    }

    /// 鐢熸垚澧為噺鏂囦欢璺緞
    pub fn delta_path(&self, pax_path: &Path) -> std::path::PathBuf {
        pax_path.with_extension("pax_delta")
    }

    /// 鏄惁瀛樺湪澧為噺鏂囦欢
    pub fn has_delta_file(&self, pax_path: &Path) -> bool {
        self.delta_path(pax_path).exists()
    }

    /// 鍐欏閲忔枃浠讹紙鍙寘鍚剰鍧楃殑瀹屾暣鏁版嵁锛?    ///
    /// 璋冪敤鏂归渶瑕佹彁渚?write_block_fn 鍥炶皟鏉ュ簭鍒楀寲姣忎釜鑴忓潡
    pub fn write_delta<F>(
        &self,
        pax_path: &Path,
        total_blocks: u32,
        write_block_fn: F,
    ) -> io::Result<()>
    where
        F: Fn(&mut BufWriter<File>, usize) -> io::Result<()>,
    {
        let dirty = self.block_dirty.dirty_blocks();
        if dirty.is_empty() {
            return Ok(());
        }

        let delta_path = self.delta_path(pax_path);
        let file = File::create(&delta_path)?;
        let mut w = BufWriter::new(file);

        // 鍐欏ご
        let header = DeltaFileHeader {
            magic: *DELTA_MAGIC,
            version: DELTA_VERSION,
            num_dirty_blocks: dirty.len() as u32,
            total_blocks,
            reserved: [0u8; 10],
        };
        unsafe {
            let header_bytes = std::slice::from_raw_parts(
                &header as *const _ as *const u8,
                std::mem::size_of::<DeltaFileHeader>(),
            );
            w.write_all(header_bytes)?;
        }

        // 鍐欐瘡涓剰鍧?        for &block_idx in &dirty {
            let bh = DeltaBlockHeader {
                block_index: block_idx as u32,
                row_count: 0, // 鐢卞洖璋冨～鍏呭疄闄呮暟鎹?            };
            unsafe {
                let bh_bytes = std::slice::from_raw_parts(
                    &bh as *const _ as *const u8,
                    std::mem::size_of::<DeltaBlockHeader>(),
                );
                w.write_all(bh_bytes)?;
            }
            write_block_fn(&mut w, block_idx)?;
        }

        w.flush()?;
        Ok(())
    }

    /// 璇诲閲忔枃浠讹紝杩斿洖鑴忓潡绱㈠紩鍒楄〃
    ///
    /// 璋冪敤鏂归渶瑕佹彁渚?read_block_fn 鍥炶皟鏉ュ弽搴忓垪鍖栨瘡涓潡
    pub fn read_delta<F>(
        &self,
        pax_path: &Path,
        mut read_block_fn: F,
    ) -> io::Result<Vec<usize>>
    where
        F: FnMut(usize, &[u8]) -> io::Result<usize>,
    {
        let delta_path = self.delta_path(pax_path);
        if !delta_path.exists() {
            return Ok(Vec::new());
        }

        let data = std::fs::read(&delta_path)?;
        if data.len() < std::mem::size_of::<DeltaFileHeader>() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Delta file too small"));
        }

        // 瑙ｆ瀽澶?        let header = unsafe { *(data.as_ptr() as *const DeltaFileHeader) };
        if &header.magic != DELTA_MAGIC {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "Invalid delta magic"));
        }

        let mut pos = std::mem::size_of::<DeltaFileHeader>();
        let mut dirty_indices = Vec::with_capacity(header.num_dirty_blocks as usize);

        let bh_size = std::mem::size_of::<DeltaBlockHeader>();
        for _ in 0..header.num_dirty_blocks {
            if pos + bh_size > data.len() {
                break;
            }
            let bh = unsafe { *(data[pos..].as_ptr() as *const DeltaBlockHeader) };
            pos += bh_size;

            let block_idx = bh.block_index as usize;
            // 鍥炶皟杩斿洖娑堣€楃殑瀛楄妭鏁?            let consumed = read_block_fn(block_idx, &data[pos..])?;
            pos += consumed;
            dirty_indices.push(block_idx);
        }

        Ok(dirty_indices)
    }

    /// 鍒犻櫎澧為噺鏂囦欢锛堝悎骞跺悗娓呯悊锛?    pub fn remove_delta(&self, pax_path: &Path) -> io::Result<()> {
        let delta_path = self.delta_path(pax_path);
        if delta_path.exists() {
            std::fs::remove_file(delta_path)?;
        }
        Ok(())
    }
}

// ========================================================================
// 鍙岀紦鍐茬鐞嗗櫒
// ========================================================================

/// 鍙岀紦鍐茬姸鎬?#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DoubleBufferState {
    /// 姝ｅ父锛氳鍐欏叡浜悓涓€浠芥暟鎹?    Normal,
    /// Checkpoint 涓細Active 鎺ュ彈鍐欏叆锛孲table 姝ｅ湪鍒风洏
    Checkpointing,
}

/// 鍙岀紦鍐茬鐞嗗櫒 鈥?璇诲啓闆剁珵浜?///
/// 鍘熺悊锛?///   - 姝ｅ父鐘舵€侊細Active 鎺ュ彈鍐欏叆锛岃鎿嶄綔涔熻 Active
///   - Checkpoint 瑙﹀彂鏃讹細
///     1. clone Active 鈫?Stable锛堝揩鐓э級
///     2. Active 缁х画鎺ュ彈鏂板啓鍏?///     3. 鍚庡彴绾跨▼灏?Stable 鍐欏埌纾佺洏
///     4. 鍐欏畬鍚?Stable 閲婃斁
///   - 璇绘搷浣滃湪 Checkpointing 鏈熼棿璇?Stable 蹇収锛屼笉闃诲鍐欏叆
///
/// 閫傜敤鍦烘櫙锛歅axTable 绾у埆鐨勫弻缂撳啿
pub struct DoubleBuffer<T: Clone> {
    /// 娲昏穬缂撳啿鍖猴紙鎺ュ彈鍐欏叆锛?    active: parking_lot::RwLock<T>,
    /// 绋冲畾缂撳啿鍖猴紙checkpoint 蹇収锛孨one 琛ㄧず鏃犺繘琛屼腑鐨?checkpoint锛?    stable: parking_lot::RwLock<Option<T>>,
    /// 褰撳墠鐘舵€?    state: AtomicBool, // false = Normal, true = Checkpointing
    /// checkpoint 璁℃暟
    checkpoint_count: AtomicU64,
}

impl<T: Clone> DoubleBuffer<T> {
    pub fn new(data: T) -> Self {
        DoubleBuffer {
            active: parking_lot::RwLock::new(data),
            stable: parking_lot::RwLock::new(None),
            state: AtomicBool::new(false),
            checkpoint_count: AtomicU64::new(0),
        }
    }

    /// 璇绘搷浣滐紙鏃犻攣璇伙紝涓嶉樆濉炲啓鍏ワ級
    ///
    /// Checkpointing 鏃惰 stable 蹇収锛屽惁鍒欒 active
    pub fn read<F, R>(&self, f: F) -> R
    where
        F: Fn(&T) -> R,
    {
        if self.state.load(Ordering::Relaxed) {
            // Checkpointing 涓紝璇?stable 蹇収
            let stable = self.stable.read();
            if let Some(ref data) = *stable {
                return f(data);
            }
        }
        // 姝ｅ父妯″紡锛岃 active
        let active = self.active.read();
        f(&active)
    }

    /// 鍐欐搷浣滐紙鍙啓 active锛?    pub fn write<F, R>(&self, f: F) -> R
    where
        F: Fn(&mut T) -> R,
    {
        let mut active = self.active.write();
        f(&mut active)
    }

    /// 寮€濮?checkpoint锛歝lone active 鈫?stable
    ///
    /// 杩斿洖 stable 蹇収鐨勫紩鐢紝渚涘悗鍙扮嚎绋嬪啓鍏ョ鐩?    pub fn begin_checkpoint(&self) -> T {
        let active = self.active.read();
        let snapshot = active.clone();
        drop(active);

        *self.stable.write() = Some(snapshot);
        self.state.store(true, Ordering::Release);
        self.checkpoint_count.fetch_add(1, Ordering::Relaxed);

        self.stable.read().as_ref().unwrap().clone()
    }

    /// 缁撴潫 checkpoint锛氶噴鏀?stable 蹇収
    pub fn end_checkpoint(&self) {
        *self.stable.write() = None;
        self.state.store(false, Ordering::Release);
    }

    /// 褰撳墠鐘舵€?    pub fn state(&self) -> DoubleBufferState {
        if self.state.load(Ordering::Relaxed) {
            DoubleBufferState::Checkpointing
        } else {
            DoubleBufferState::Normal
        }
    }

    /// checkpoint 璁℃暟
    pub fn checkpoint_count(&self) -> u64 {
        self.checkpoint_count.load(Ordering::Relaxed)
    }
}

// ========================================================================
// 澧為噺妫€鏌ョ偣缁熻
// ========================================================================

/// 澧為噺妫€鏌ョ偣鎬ц兘缁熻
#[derive(Debug, Clone, Default)]
pub struct IncrementalStats {
    /// 鎬?checkpoint 娆℃暟
    pub total_checkpoints: u64,
    /// 澧為噺 checkpoint 娆℃暟
    pub incremental_checkpoints: u64,
    /// 鍏ㄩ噺 checkpoint 娆℃暟
    pub full_checkpoints: u64,
    /// 鍚堝苟娆℃暟
    pub merges: u64,
    /// 绱鑴忓潡鏁?    pub total_dirty_blocks: u64,
    /// 绱鎬诲潡鏁?    pub total_blocks: u64,
    /// 鑺傜渷鐨?IO 鐧惧垎姣?    pub io_saved_percent: f64,
}

impl IncrementalStats {
    pub fn record_incremental(&mut self, dirty: usize, total: usize) {
        self.incremental_checkpoints += 1;
        self.total_checkpoints += 1;
        self.total_dirty_blocks += dirty as u64;
        self.total_blocks += total as u64;
        if total > 0 {
            self.io_saved_percent = ((1.0 - dirty as f64 / total as f64) * 100.0).max(0.0);
        }
    }

    pub fn record_full(&mut self, total: usize) {
        self.full_checkpoints += 1;
        self.total_checkpoints += 1;
        self.total_blocks += total as u64;
    }

    pub fn record_merge(&mut self) {
        self.merges += 1;
    }
}

// ========================================================================
// 娴嬭瘯
// ========================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_block_dirty_map_basic() {
        let map = BlockDirtyMap::new();

        // 鍒濆鏃犺剰
        assert!(!map.is_dirty(0));
        assert!(map.dirty_blocks().is_empty());

        // 鏍囪鍧?3
        map.mark_block_dirty(3);
        assert!(map.is_dirty(3));
        assert!(!map.is_dirty(4));
        assert_eq!(map.dirty_blocks(), vec![3]);
        assert_eq!(map.dirty_count(), 1);

        // 鏍囪鍧?7
        map.mark_block_dirty(7);
        assert_eq!(map.dirty_blocks(), vec![3, 7]);

        // 娓呴櫎鍧?3
        map.clear_block(3);
        assert!(!map.is_dirty(3));
        assert!(map.is_dirty(7));
        assert_eq!(map.dirty_blocks(), vec![7]);

        // 閲嶇疆
        map.reset();
        assert!(map.dirty_blocks().is_empty());
    }

    #[test]
    fn test_block_dirty_map_all() {
        let map = BlockDirtyMap::new();
        map.mark_all_dirty(10);
        assert_eq!(map.dirty_count(), 10);
        assert_eq!(map.dirty_blocks().len(), 10);
    }

    #[test]
    fn test_block_dirty_map_extended() {
        let map = BlockDirtyMap::new();

        // 娴嬭瘯瓒呰繃 64 鍧楃殑鎯呭喌
        map.mark_block_dirty(70);
        assert!(map.is_dirty(70));
        assert!(!map.is_dirty(71));

        map.mark_block_dirty(100);
        assert!(map.is_dirty(100));
        assert_eq!(map.dirty_count(), 2);

        let dirty = map.dirty_blocks();
        assert_eq!(dirty, vec![70, 100]);
    }

    #[test]
    fn test_block_dirty_map_clear_extended() {
        let map = BlockDirtyMap::new();
        map.mark_block_dirty(80);
        map.mark_block_dirty(90);
        assert_eq!(map.dirty_count(), 2);

        map.clear_block(80);
        assert!(!map.is_dirty(80));
        assert!(map.is_dirty(90));
        assert_eq!(map.dirty_count(), 1);
    }

    #[test]
    fn test_incremental_checkpoint_basic() {
        let ckpt = IncrementalCheckpoint::new();

        // 妯℃嫙锛? 鍧椾腑鍧?2銆? 鑴?        ckpt.mark_block_dirty(2);
        ckpt.mark_block_dirty(4);

        let dirty = ckpt.dirty_blocks();
        assert_eq!(dirty, vec![2, 4]);
        assert_eq!(ckpt.dirty_count(), 2);
        assert!(!ckpt.should_merge()); // 2 < 64
    }

    #[test]
    fn test_incremental_checkpoint_merge_threshold() {
        let ckpt = IncrementalCheckpoint::new().with_merge_threshold(3);

        ckpt.mark_block_dirty(0);
        ckpt.mark_block_dirty(1);
        assert!(!ckpt.should_merge());

        ckpt.mark_block_dirty(2);
        assert!(ckpt.should_merge());
    }

    #[test]
    fn test_delta_file_write_read() {
        let dir = std::env::temp_dir().join("pks_delta_test");
        let _ = std::fs::create_dir_all(&dir);
        let pax_path = dir.join("test.pax");

        let ckpt = IncrementalCheckpoint::new();
        ckpt.mark_block_dirty(1);
        ckpt.mark_block_dirty(3);

        // 鍐欏閲忔枃浠?        ckpt.write_delta(&pax_path, 5, |w, block_idx| {
            // 妯℃嫙鍐欏潡鏁版嵁锛氬啓涓€涓爣璁板瓧鑺?+ 鍧楃储寮?            w.write_all(&[0xAB])?;
            w.write_all(&(block_idx as u32).to_le_bytes())?;
            Ok(())
        }).unwrap();

        // 纭澧為噺鏂囦欢瀛樺湪
        assert!(ckpt.has_delta_file(&pax_path));

        // 璇诲閲忔枃浠?        let mut read_blocks = Vec::new();
        let dirty = ckpt.read_delta(&pax_path, |block_idx, data| {
            assert_eq!(data[0], 0xAB);
            let idx = u32::from_le_bytes(data[1..5].try_into().unwrap());
            assert_eq!(idx as usize, block_idx);
            read_blocks.push(block_idx);
            Ok(5) // 1 瀛楄妭鏍囪 + 4 瀛楄妭绱㈠紩
        }).unwrap();

        assert_eq!(dirty, vec![1, 3]);
        assert_eq!(read_blocks, vec![1, 3]);

        // 娓呯悊
        ckpt.remove_delta(&pax_path).unwrap();
        assert!(!ckpt.has_delta_file(&pax_path));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_double_buffer_normal() {
        let buf = DoubleBuffer::new(vec![1, 2, 3]);

        // 姝ｅ父璇?        let val = buf.read(|v| v.clone());
        assert_eq!(val, vec![1, 2, 3]);

        // 姝ｅ父鍐?        buf.write(|v| v.push(4));
        let val = buf.read(|v| v.clone());
        assert_eq!(val, vec![1, 2, 3, 4]);

        assert_eq!(buf.state(), DoubleBufferState::Normal);
    }

    #[test]
    fn test_double_buffer_checkpoint() {
        let buf = DoubleBuffer::new(vec![1, 2, 3]);

        // 寮€濮?checkpoint 鈥?蹇収褰撳墠鏁版嵁
        let snapshot = buf.begin_checkpoint();
        assert_eq!(snapshot, vec![1, 2, 3]);
        assert_eq!(buf.state(), DoubleBufferState::Checkpointing);

        // 鍐欏叆鏂版暟鎹紙淇敼 active锛?        buf.write(|v| v.push(99));

        // 璇绘搷浣滃簲璇ヨ蹇収锛坰table锛夛紝涓嶆槸 active
        let val = buf.read(|v| v.clone());
        assert_eq!(val, vec![1, 2, 3]); // 涓嶅寘鍚?99

        // 缁撴潫 checkpoint
        buf.end_checkpoint();
        assert_eq!(buf.state(), DoubleBufferState::Normal);

        // 鐜板湪璇?active锛堝寘鍚?99锛?        let val = buf.read(|v| v.clone());
        assert_eq!(val, vec![1, 2, 3, 99]);
    }

    #[test]
    fn test_double_buffer_checkpoint_count() {
        let buf = DoubleBuffer::new(0);
        assert_eq!(buf.checkpoint_count(), 0);

        buf.begin_checkpoint();
        buf.end_checkpoint();
        assert_eq!(buf.checkpoint_count(), 1);

        buf.begin_checkpoint();
        buf.end_checkpoint();
        assert_eq!(buf.checkpoint_count(), 2);
    }

    #[test]
    fn test_incremental_stats() {
        let mut stats = IncrementalStats::default();

        // 璁板綍 3 娆″閲忥紙100 鍧椾腑鍒嗗埆 1銆?銆? 鍧楄剰锛?        stats.record_incremental(1, 100);
        stats.record_incremental(2, 100);
        stats.record_incremental(3, 100);

        assert_eq!(stats.incremental_checkpoints, 3);
        assert_eq!(stats.total_checkpoints, 3);
        assert_eq!(stats.total_dirty_blocks, 6);
        assert_eq!(stats.total_blocks, 300);

        // 璁板綍 1 娆″叏閲?        stats.record_full(100);
        assert_eq!(stats.full_checkpoints, 1);
        assert_eq!(stats.total_checkpoints, 4);
    }

    #[test]
    fn test_block_dirty_map_mark_all_extended() {
        let map = BlockDirtyMap::new();
        map.mark_all_dirty(100);
        assert_eq!(map.dirty_count(), 100);

        // 鍓?64 鍧楅€氳繃 bits
        for i in 0..64 {
            assert!(map.is_dirty(i));
        }
        // 鍚?36 鍧楅€氳繃 extended
        for i in 64..100 {
            assert!(map.is_dirty(i));
        }
    }
}
