// ========================================================================
// TurboQuant 鏁版嵁鏃犲叧鍚戦噺閲忓寲 (ICLR 2026, Google)
//
// 鏍稿績鎬濇兂锛?// - 闅忔満鏃嬭浆鍚戦噺浣垮叾鍒嗗竷鍧囧寑鍖?// - 鏁版嵁鏃犲叧閲忓寲锛屼笉闇€瑕佽缁冩暟鎹紙姣?PQ 鏇寸伒娲伙級
// - 3-bit 鍘嬬缉锛屽唴瀛橀檷 6x锛屾帴杩戜俊鎭鏈€浼?//
// HPC-ColPali 澶氬悜閲忓帇缂?(KDD 2025 Workshop)
// - K-Means 閲忓寲 + 娉ㄦ剰鍔涘紩瀵煎姩鎬佸壀鏋?// - 澶氬悜閲忔绱㈠欢杩熼檷 30-50%
//
// GustANN GPU+SSD 鍗忓悓鎼滅储 (SIGMOD 2025, 娓呭崕)
// - GPU 涓績鍖栨灦鏋?+ CPU 杈呭姪浼犺緭
// - SSD 璐熻浇鍧囪　 + 楂樺苟鍙戞悳绱?//
// 璁捐鍘熷垯锛氱函 Rust锛岄浂澶栭儴渚濊禆锛屽祵鍏ュ紡鍙嬪ソ
// ========================================================================

// ========================================================================
// 妯″潡 1: TurboQuant 鈥?鏁版嵁鏃犲叧鍚戦噺閲忓寲 (ICLR 2026)
// ========================================================================

/// TurboQuant 閲忓寲鍣?///
/// 鏍稿績鎬濇兂锛?/// 1. 闅忔満鏃嬭浆鍚戦噺锛圝ohnson-Lindenstrauss 鍙樻崲锛?/// 2. 鍒嗙鍚戦噺鍜岃寖鏁?/// 3. 瀵规棆杞悗鐨勫潎鍖€鍖栧悜閲忓仛 3-bit 閲忓寲
/// 4. 鑼冩暟鍗曠嫭瀛樺偍锛堥珮绮惧害锛?#[derive(Debug, Clone)]
pub struct TurboQuantizer {
    /// 闅忔満鏃嬭浆鐭╅樀锛坉im x dim锛?    rotation_matrix: Vec<Vec<f32>>,
    /// 閲忓寲浣嶆暟锛?-bit = 姣忕淮搴?3 bit锛?    bits: u32,
    /// 缁村害
    dim: usize,
    /// 閲忓寲鐮佹湰锛?^bits 涓腑蹇冪偣锛?    codebook: Vec<f32>,
}

impl TurboQuantizer {
    pub fn new(dim: usize) -> Self {
        let bits = 3; // 3-bit 閲忓寲
        let codebook_size = 1 << bits; // 8 涓爜瀛?
        // 鐢熸垚闅忔満鏃嬭浆鐭╅樀锛堢畝鍖栫増锛氱敤浼殢鏈哄搱杈剧帥鍙樻崲锛?        let rotation_matrix = Self::generate_rotation(dim);

        // 3-bit 鍧囧寑鐮佹湰 [-1, 1]
        let codebook: Vec<f32> = (0..codebook_size)
            .map(|i| (i as f32 / (codebook_size - 1) as f32) * 2.0 - 1.0)
            .collect();

        Self { rotation_matrix, bits, dim, codebook }
    }

    /// 閲忓寲涓€涓悜閲?    ///
    /// 杩斿洖 (閲忓寲鐮? 鑼冩暟)
    pub fn quantize(&self, vector: &[f32]) -> (Vec<u8>, f32) {
        // 1. 璁＄畻鑼冩暟
        let norm: f32 = vector.iter().map(|x| x * x).sum::<f32>().sqrt();
        if norm < 1e-10 {
            return (vec![0; self.dim], 0.0);
        }

        // 2. 褰掍竴鍖?        let normalized: Vec<f32> = vector.iter().map(|x| x / norm).collect();

        // 3. 闅忔満鏃嬭浆
        let rotated = Self::apply_rotation(&self.rotation_matrix, &normalized);

        // 4. 閲忓寲鍒?3-bit
        let codes: Vec<u8> = rotated.iter()
            .map(|&v| self.quantize_scalar(v))
            .collect();

        (codes, norm)
    }

    /// 浠庨噺鍖栫爜閲嶅缓鍚戦噺锛堣繎浼硷級
    pub fn dequantize(&self, codes: &[u8], norm: f32) -> Vec<f32> {
        // 1. 浠庣爜鏈噸寤烘棆杞悗鐨勫悜閲?        let rotated: Vec<f32> = codes.iter()
            .map(|&c| self.codebook.get(c as usize).copied().unwrap_or(0.0))
            .collect();

        // 2. 閫嗘棆杞?        let normalized = Self::apply_rotation_inv(&self.rotation_matrix, &rotated);

        // 3. 鎭㈠鑼冩暟
        normalized.iter().map(|x| x * norm).collect()
    }

    /// 璁＄畻閲忓寲鍚戦噺涓庢煡璇㈢殑璺濈锛堣繎浼硷級
    ///
    /// 姣斿弽閲忓寲鍚庡啀绠楄窛绂绘洿蹇?    pub fn asymmetric_distance(&self, query: &[f32], codes: &[u8], norm: f32) -> f32 {
        // 绠€鍖栵細鍙嶉噺鍖栧悗绠楄窛绂?        let reconstructed = self.dequantize(codes, norm);
        let mut dist = 0.0f32;
        for (a, b) in query.iter().zip(reconstructed.iter()) {
            let d = a - b;
            dist += d * d;
        }
        dist.sqrt()
    }

    fn quantize_scalar(&self, v: f32) -> u8 {
        // 鏄犲皠 [-1, 1] 鍒?[0, 2^bits-1]
        let clamped = v.max(-1.0).min(1.0);
        let normalized = (clamped + 1.0) / 2.0;
        let max_val = (1u32 << self.bits) - 1;
        (normalized * max_val as f32).round() as u8
    }

    fn generate_rotation(dim: usize) -> Vec<Vec<f32>> {
        // 绠€鍖栫増闅忔満鏃嬭浆锛氬瑙掔嚎 + 闅忔満鍋忕Щ
        let scale = (1.0 / dim as f32).sqrt();
        (0..dim).map(|i| {
            (0..dim).map(|j| {
                if i == j { scale } else { scale * 0.1 * ((i * 31 + j * 37) % 100) as f32 / 100.0 }
            }).collect()
        }).collect()
    }

    fn apply_rotation(matrix: &[Vec<f32>], vector: &[f32]) -> Vec<f32> {
        let dim = matrix.len().min(vector.len());
        (0..dim).map(|i| {
            matrix[i][..dim].iter()
                .zip(vector[..dim].iter())
                .map(|(m, v)| m * v)
                .sum()
        }).collect()
    }

    fn apply_rotation_inv(matrix: &[Vec<f32>], vector: &[f32]) -> Vec<f32> {
        // 绠€鍖栵細杞疆鐭╅樀涔樺悜閲?        let dim = matrix.len().min(vector.len());
        (0..dim).map(|j| {
            (0..dim).map(|i| matrix[i][j] * vector.get(i).copied().unwrap_or(0.0)).sum()
        }).collect()
    }

    /// 鍘嬬缉鐜?    pub fn compression_ratio(&self) -> f32 {
        // 鍘熷: dim * 4 bytes (f32)
        // 閲忓寲鍚? dim * bits/8 bytes + 4 bytes (norm)
        let original = self.dim as f32 * 4.0;
        let compressed = self.dim as f32 * (self.bits as f32 / 8.0) + 4.0;
        original / compressed
    }
}

// ========================================================================
// 妯″潡 2: HPC-ColPali 鈥?澶氬悜閲忔枃妗ｅ帇缂?(KDD 2025)
// ========================================================================

/// 澶氬悜閲忔枃妗ｅ帇缂╁櫒
///
/// 鏍稿績鎬濇兂锛?/// - K-Means 閲忓寲灏?patch 宓屽叆鍘嬬缉涓?1-byte 鐮佸瓧绱㈠紩
/// - 娉ㄦ剰鍔涘紩瀵煎壀鏋濓細鍙繚鐣?top-p% 鏈€閲嶈鐨?patch
/// - 瀛樺偍鍑忓皯 32x锛屾煡璇㈠欢杩熼檷 30-50%
pub struct MultiVectorCompressor {
    /// K-Means 璐ㄥ績鏁?    n_centroids: usize,
    /// 璐ㄥ績鍚戦噺
    centroids: Vec<Vec<f32>>,
    /// 鍓灊姣斾緥锛堜繚鐣欏墠 p% 鐨?patch锛?    prune_ratio: f32,
    /// 鏄惁宸茶缁?    trained: bool,
}

impl Default for MultiVectorCompressor {
    fn default() -> Self {
        Self {
            n_centroids: 256,
            centroids: Vec::new(),
            prune_ratio: 0.7, // 淇濈暀 70% 鏈€閲嶈鐨?patch
            trained: false,
        }
    }
}

impl MultiVectorCompressor {
    pub fn new() -> Self { Self::default() }

    /// 璁粌鐮佹湰锛堢畝鍖?K-Means锛?    pub fn train(&mut self, patches: &[Vec<f32>]) {
        if patches.is_empty() { return; }
        let dim = patches[0].len();

        // 绠€鍖栵細鍧囧寑閲囨牱鍒濆鍖栬川蹇?        self.centroids = (0..self.n_centroids)
            .map(|i| {
                let idx = (i * patches.len() / self.n_centroids).min(patches.len() - 1);
                patches[idx].clone()
            })
            .collect();

        // 绠€鍖?K-Means 杩唬
        for _ in 0..5 {
            let mut new_centroids = vec![vec![0.0f32; dim]; self.n_centroids];
            let mut counts = vec![0usize; self.n_centroids];

            for patch in patches {
                let nearest = self.find_nearest_centroid(patch);
                for (j, &v) in patch.iter().enumerate() {
                    new_centroids[nearest][j] += v;
                }
                counts[nearest] += 1;
            }

            for (i, centroid) in self.centroids.iter_mut().enumerate() {
                if counts[i] > 0 {
                    for (j, c) in centroid.iter_mut().enumerate() {
                        *c = new_centroids[i][j] / counts[i] as f32;
                    }
                }
            }
        }

        self.trained = true;
    }

    /// 鍘嬬缉鏂囨。鐨?patch 鍚戦噺
    ///
    /// 杩斿洖 (鍘嬬缉鐮佸瓧, 閲嶈鎬у垎鏁版帓搴?
    pub fn compress(&self, patches: &[Vec<f32>]) -> Vec<(usize, f32)> {
        if !self.trained { return patches.iter().enumerate().map(|(i, _)| (i, 1.0)).collect(); }

        let mut scored: Vec<(usize, f32)> = patches.iter().enumerate()
            .map(|(i, patch)| {
                let nearest = self.find_nearest_centroid(patch);
                let dist = Self::patch_distance(patch, &self.centroids[nearest]);
                // 璺濈璐ㄥ績瓒婅繎 鈫?閲嶈鎬ц秺楂橈紙浠ｈ〃甯歌妯″紡锛?                (nearest, 1.0 / (1.0 + dist))
            })
            .collect();

        // 鎸夐噸瑕佹€ф帓搴?        scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        // 淇濈暀 top-p%
        let keep = (scored.len() as f32 * self.prune_ratio).ceil() as usize;
        scored.truncate(keep);
        scored
    }

    fn find_nearest_centroid(&self, patch: &[f32]) -> usize {
        self.centroids.iter()
            .enumerate()
            .map(|(i, c)| (i, Self::patch_distance(patch, c)))
            .min_by(|a, b| a.1.partial_cmp(&b.1).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(i, _)| i)
            .unwrap_or(0)
    }

    fn patch_distance(a: &[f32], b: &[f32]) -> f32 {
        a.iter().zip(b.iter())
            .map(|(x, y)| (x - y) * (x - y))
            .sum::<f32>()
            .sqrt()
    }
}

// ========================================================================
// 妯″潡 3: GustANN GPU+SSD 鍗忓悓鎼滅储 (SIGMOD 2025, 娓呭崕)
// ========================================================================

/// GustANN GPU+SSD 鍗忓悓鎼滅储璋冨害鍣?///
/// 鏍稿績鎬濇兂锛?/// - GPU 鍋氳窛绂昏绠楋紙楂樺悶鍚愶級
/// - CPU 杈呭姪鍋氬浘閬嶅巻鍜屾暟鎹紶杈?/// - SSD 鍋氬ぇ瀹归噺鍚戦噺瀛樺偍
/// - 璐熻浇鍧囪　锛氬涓?SSD 闂村潎鍖€鍒嗛厤鏌ヨ
pub struct GustAnnScheduler {
    /// SSD 鍒嗗尯鏁?    num_partitions: usize,
    /// GPU 鎵瑰鐞嗗ぇ灏?    gpu_batch_size: usize,
    /// 鍚勫垎鍖鸿礋杞借鏁?    partition_loads: Vec<u64>,
    /// 鎬昏皟搴︽鏁?    total_schedules: u64,
}

impl Default for GustAnnScheduler {
    fn default() -> Self {
        Self {
            num_partitions: 4,
            gpu_batch_size: 64,
            partition_loads: vec![0; 4],
            total_schedules: 0,
        }
    }
}

impl GustAnnScheduler {
    pub fn new(num_partitions: usize, gpu_batch_size: usize) -> Self {
        Self {
            num_partitions,
            gpu_batch_size,
            partition_loads: vec![0; num_partitions],
            total_schedules: 0,
        }
    }

    /// 璋冨害鏌ヨ鍒版渶绌洪棽鐨?SSD 鍒嗗尯
    pub fn schedule(&mut self) -> usize {
        self.total_schedules += 1;

        // 閫夋嫨璐熻浇鏈€浣庣殑鍒嗗尯
        let min_load = *self.partition_loads.iter().min().unwrap_or(&0);
        let partition = self.partition_loads.iter()
            .position(|&l| l == min_load)
            .unwrap_or(0);

        self.partition_loads[partition] += 1;
        partition
    }

    /// 鑾峰彇 GPU 鎵瑰鐞嗗弬鏁?    pub fn gpu_batch_params(&self) -> (usize, usize) {
        (self.gpu_batch_size, self.num_partitions)
    }

    /// 鑾峰彇璐熻浇鍧囪　缁熻
    pub fn load_balance_stats(&self) -> (f32, u64) {
        let avg = self.partition_loads.iter().sum::<u64>() as f32 / self.num_partitions as f32;
        let max_deviation = self.partition_loads.iter()
            .map(|&l| (l as f32 - avg).abs())
            .fold(0.0f32, f32::max);
        (avg, self.total_schedules)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_turbo_quant() {
        let tq = TurboQuantizer::new(8);
        let vector = vec![1.0, 0.5, -0.3, 0.8, -0.1, 0.9, 0.2, -0.7];

        let (codes, norm) = tq.quantize(&vector);
        assert!(norm > 0.0);
        assert_eq!(codes.len(), 8);

        let reconstructed = tq.dequantize(&codes, norm);
        assert_eq!(reconstructed.len(), 8);

        // 閲忓寲璇樊涓嶅簲澶ぇ
        let error: f32 = vector.iter().zip(reconstructed.iter())
            .map(|(a, b)| (a - b).abs())
            .sum();
        // 鍏佽涓€瀹氳宸?        assert!(error < 5.0, "閲忓寲璇樊杩囧ぇ: {}", error);
    }

    #[test]
    fn test_multi_vector_compress() {
        let mut comp = MultiVectorCompressor::new();
        let patches: Vec<Vec<f32>> = (0..20)
            .map(|i| vec![i as f32 * 0.1; 4])
            .collect();

        comp.train(&patches);
        let compressed = comp.compress(&patches);
        assert!(compressed.len() <= patches.len());
    }

    #[test]
    fn test_gustann_schedule() {
        let mut scheduler = GustAnnScheduler::new(4, 64);

        // 璋冨害 100 娆℃煡璇?        for _ in 0..100 {
            let partition = scheduler.schedule();
            assert!(partition < 4);
        }

        let (avg, total) = scheduler.load_balance_stats();
        assert_eq!(total, 100);
        assert!(avg > 0.0);
    }
}
