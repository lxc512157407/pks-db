/// 鍚戦噺璺濈璁＄畻妯″潡
///
/// 鏀寔涓夌璺濈搴﹂噺锛?/// - Cosine: 浣欏鸡璺濈 = 1 - cos(a,b)
/// - L2: 娆у嚑閲屽緱璺濈
/// - InnerProduct: 鍐呯Н璺濈 = -dot(a,b)锛堣礋鍐呯Н锛岃秺灏忚秺鐩镐技锛?///
/// 鎬ц兘浼樺寲锛?/// - x86_64 骞冲彴鑷姩浣跨敤 AVX2+FMA SIMD 鎸囦护
/// - aarch64 骞冲彴鑷姩浣跨敤 NEON SIMD 鎸囦护锛圤PT-3锛屽祵鍏ュ紡 ARM 浼樺寲锛?/// - 鍏朵粬骞冲彴鍥為€€鍒版爣閲忓疄鐜?use std::cmp::Ordering;

/// 璺濈搴﹂噺绫诲瀷
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum DistanceMetric {
    /// 浣欏鸡璺濈 = 1 - cos(a,b)
    Cosine,
    /// L2 娆у嚑閲屽緱璺濈
    L2,
    /// 鍐呯Н璺濈 = -dot(a,b)锛岄€傜敤浜庡凡褰掍竴鍖栫殑鏈€澶у唴绉悳绱?    InnerProduct,
}

/// 璁＄畻涓や釜鍚戦噺涔嬮棿鐨勮窛绂伙紙SIMD 浼樺寲锛?pub fn distance(a: &[f32], b: &[f32], metric: DistanceMetric) -> f32 {
    match metric {
        DistanceMetric::Cosine => distance_cosine_simd(a, b),
        DistanceMetric::L2 => distance_l2_simd(a, b),
        DistanceMetric::InnerProduct => distance_ip_simd(a, b),
    }
}

/// 褰掍竴鍖栧悜閲忓埌鍗曚綅闀垮害
pub fn normalize(vec: &mut [f32]) {
    let norm: f32 = vec.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        for v in vec.iter_mut() {
            *v /= norm;
        }
    }
}

// ========================================================================
// SIMD 浼樺寲鐨?L2 璺濈
// ========================================================================

/// AVX2 鍔犻€熺殑 L2 璺濈璁＄畻锛堝唴閮?unsafe 瀹炵幇锛?///
/// # 瀹夊叏鎬ц鏄?/// 姝ゅ嚱鏁颁娇鐢?`#[target_feature(enable = "avx2,fma")]`锛孯ust 瑕佹眰姝ょ被鍑芥暟
/// 蹇呴』鏍囪涓?`unsafe`銆傝皟鐢ㄦ柟锛坄distance_l2_simd`锛夊凡鍦ㄨ皟鐢ㄥ墠閫氳繃
/// `is_x86_feature_detected!("avx2")` 杩愯鏃舵娴嬬‘淇?CPU 鏀寔 AVX2+FMA锛?/// 鍥犳瀹為檯璋冪敤鏄畨鍏ㄧ殑銆?#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn distance_l2_simd_avx2(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::x86_64::*;

    let n = a.len();
    let mut sum = _mm256_setzero_ps();
    let mut i = 0;

    while i + 8 <= n {
        let va = _mm256_loadu_ps(a.as_ptr().add(i));
        let vb = _mm256_loadu_ps(b.as_ptr().add(i));
        let diff = _mm256_sub_ps(va, vb);
        let sq = _mm256_mul_ps(diff, diff);
        sum = _mm256_add_ps(sum, sq);
        i += 8;
    }

    let mut result: [f32; 8] = [0.0; 8];
    _mm256_storeu_ps(result.as_mut_ptr(), sum);
    let mut final_sum = result.iter().sum::<f32>();

    while i < n {
        let diff = a[i] - b[i];
        final_sum += diff * diff;
        i += 1;
    }

    final_sum.sqrt()
}

/// OPT-3: ARM NEON 鍔犻€熺殑 L2 璺濈璁＄畻锛坅arch64 宓屽叆寮忎紭鍖栵級
///
/// 姣忔澶勭悊 4 涓?f32锛?28-bit NEON 瀵勫瓨鍣級锛岄鏈熸彁鍗?30-50%銆?/// NEON 鍦?aarch64 涓婃槸鏍囬厤锛屾棤闇€杩愯鏃舵娴嬨€?#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn distance_l2_simd_neon(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::aarch64::*;

    let n = a.len();
    let mut sum = vdupq_n_f32(0.0);
    let mut i = 0;

    // 姣忔澶勭悊 4 涓?f32
    while i + 4 <= n {
        let va = vld1q_f32(a.as_ptr().add(i));
        let vb = vld1q_f32(b.as_ptr().add(i));
        let diff = vsubq_f32(va, vb);
        let sq = vmulq_f32(diff, diff);
        sum = vaddq_f32(sum, sq);
        i += 4;
    }

    // NEON 妯悜鐩稿姞
    let mut final_sum = vaddvq_f32(sum);

    // 鍓╀綑鏍囬噺澶勭悊
    while i < n {
        let diff = a[i] - b[i];
        final_sum += diff * diff;
        i += 1;
    }

    final_sum.sqrt()
}

fn distance_l2_simd(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            unsafe {
                return distance_l2_simd_avx2(a, b);
            }
        }
    }

    // OPT-3: aarch64 NEON 鍔犻€燂紙宓屽叆寮?ARM 骞冲彴锛?    #[cfg(target_arch = "aarch64")]
    {
        unsafe {
            return distance_l2_simd_neon(a, b);
        }
    }

    a.iter()
        .zip(b.iter())
        .map(|(x, y)| (x - y) * (x - y))
        .sum::<f32>()
        .sqrt()
}

// ========================================================================
// SIMD 浼樺寲鐨勪綑寮﹁窛绂?// ========================================================================

/// AVX2 鍔犻€熺殑浣欏鸡璺濈璁＄畻锛堝唴閮?unsafe 瀹炵幇锛?///
/// # 瀹夊叏鎬ц鏄?/// 鍚?`distance_l2_simd_avx2`锛岀敱 `distance_cosine_simd` 閫氳繃杩愯鏃?/// CPU 鐗规€ф娴嬩繚璇佸畨鍏ㄨ皟鐢ㄣ€?#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn distance_cosine_simd_avx2(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::x86_64::*;

    let n = a.len();
    let mut dot = _mm256_setzero_ps();
    let mut norm_a = _mm256_setzero_ps();
    let mut norm_b = _mm256_setzero_ps();
    let mut i = 0;

    while i + 8 <= n {
        let va = _mm256_loadu_ps(a.as_ptr().add(i));
        let vb = _mm256_loadu_ps(b.as_ptr().add(i));
        dot = _mm256_add_ps(dot, _mm256_mul_ps(va, vb));
        norm_a = _mm256_add_ps(norm_a, _mm256_mul_ps(va, va));
        norm_b = _mm256_add_ps(norm_b, _mm256_mul_ps(vb, vb));
        i += 8;
    }

    let mut dot_result: [f32; 8] = [0.0; 8];
    let mut norm_a_result: [f32; 8] = [0.0; 8];
    let mut norm_b_result: [f32; 8] = [0.0; 8];
    _mm256_storeu_ps(dot_result.as_mut_ptr(), dot);
    _mm256_storeu_ps(norm_a_result.as_mut_ptr(), norm_a);
    _mm256_storeu_ps(norm_b_result.as_mut_ptr(), norm_b);

    let mut final_dot = dot_result.iter().sum::<f32>();
    // H41 淇锛歴calar tail 闇€绱姞鍒?骞虫柟鍜?鑰岄潪宸?sqrt 鐨勫€笺€?    // 鍏堝悎骞跺钩鏂瑰拰锛屾渶鍚庣粺涓€ sqrt锛屽惁鍒欓潪 8 瀵归綈缁村害 norm 閿欒銆?    let mut sum_sq_a = norm_a_result.iter().sum::<f32>();
    let mut sum_sq_b = norm_b_result.iter().sum::<f32>();

    while i < n {
        final_dot += a[i] * b[i];
        sum_sq_a += a[i] * a[i];
        sum_sq_b += b[i] * b[i];
        i += 1;
    }

    let final_norm_a = sum_sq_a.sqrt();
    let final_norm_b = sum_sq_b.sqrt();

    if final_norm_a == 0.0 || final_norm_b == 0.0 {
        1.0
    } else {
        1.0 - final_dot / (final_norm_a * final_norm_b)
    }
}

fn distance_cosine_simd(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            unsafe {
                return distance_cosine_simd_avx2(a, b);
            }
        }
    }

    // OPT-3: aarch64 NEON 鍔犻€燂紙宓屽叆寮?ARM 骞冲彴锛?    #[cfg(target_arch = "aarch64")]
    {
        unsafe {
            return distance_cosine_simd_neon(a, b);
        }
    }

    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    let norm_a: f32 = a.iter().map(|x| x * x).sum::<f32>().sqrt();
    let norm_b: f32 = b.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm_a == 0.0 || norm_b == 0.0 {
        return 1.0;
    }
    1.0 - dot / (norm_a * norm_b)
}

/// OPT-3: ARM NEON 鍔犻€熺殑浣欏鸡璺濈璁＄畻锛坅arch64 宓屽叆寮忎紭鍖栵級
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn distance_cosine_simd_neon(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::aarch64::*;

    let n = a.len();
    let mut dot = vdupq_n_f32(0.0);
    let mut norm_a = vdupq_n_f32(0.0);
    let mut norm_b = vdupq_n_f32(0.0);
    let mut i = 0;

    while i + 4 <= n {
        let va = vld1q_f32(a.as_ptr().add(i));
        let vb = vld1q_f32(b.as_ptr().add(i));
        dot = vaddq_f32(dot, vmulq_f32(va, vb));
        norm_a = vaddq_f32(norm_a, vmulq_f32(va, va));
        norm_b = vaddq_f32(norm_b, vmulq_f32(vb, vb));
        i += 4;
    }

    let mut final_dot = vaddvq_f32(dot);
    let mut final_norm_a = vaddvq_f32(norm_a);
    let mut final_norm_b = vaddvq_f32(norm_b);

    while i < n {
        final_dot += a[i] * b[i];
        final_norm_a += a[i] * a[i];
        final_norm_b += b[i] * b[i];
        i += 1;
    }

    final_norm_a = final_norm_a.sqrt();
    final_norm_b = final_norm_b.sqrt();

    if final_norm_a == 0.0 || final_norm_b == 0.0 {
        1.0
    } else {
        1.0 - final_dot / (final_norm_a * final_norm_b)
    }
}

// ========================================================================
// SIMD 浼樺寲鐨勫唴绉窛绂?// ========================================================================

/// AVX2 鍔犻€熺殑鍐呯Н璺濈璁＄畻锛堝唴閮?unsafe 瀹炵幇锛?///
/// # 瀹夊叏鎬ц鏄?/// 鍚?`distance_l2_simd_avx2`锛岀敱 `distance_ip_simd` 閫氳繃杩愯鏃?/// CPU 鐗规€ф娴嬩繚璇佸畨鍏ㄨ皟鐢ㄣ€?#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2,fma")]
unsafe fn distance_ip_simd_avx2(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::x86_64::*;

    let n = a.len();
    let mut dot = _mm256_setzero_ps();
    let mut i = 0;

    while i + 8 <= n {
        let va = _mm256_loadu_ps(a.as_ptr().add(i));
        let vb = _mm256_loadu_ps(b.as_ptr().add(i));
        dot = _mm256_add_ps(dot, _mm256_mul_ps(va, vb));
        i += 8;
    }

    let mut dot_result: [f32; 8] = [0.0; 8];
    _mm256_storeu_ps(dot_result.as_mut_ptr(), dot);
    let mut final_dot = dot_result.iter().sum::<f32>();

    while i < n {
        final_dot += a[i] * b[i];
        i += 1;
    }

    // 鍐呯Н璺濈 = -dot锛岃秺灏忚秺鐩镐技
    -final_dot
}

/// 鍐呯Н璺濈锛堟爣閲忓洖閫€ + SIMD 鍔犻€燂級
fn distance_ip_simd(a: &[f32], b: &[f32]) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        if is_x86_feature_detected!("avx2") && is_x86_feature_detected!("fma") {
            unsafe {
                return distance_ip_simd_avx2(a, b);
            }
        }
    }

    // OPT-3: aarch64 NEON 鍔犻€燂紙宓屽叆寮?ARM 骞冲彴锛?    #[cfg(target_arch = "aarch64")]
    {
        unsafe {
            return distance_ip_simd_neon(a, b);
        }
    }

    let dot: f32 = a.iter().zip(b.iter()).map(|(x, y)| x * y).sum();
    -dot
}

/// OPT-3: ARM NEON 鍔犻€熺殑鍐呯Н璺濈璁＄畻锛坅arch64 宓屽叆寮忎紭鍖栵級
#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn distance_ip_simd_neon(a: &[f32], b: &[f32]) -> f32 {
    use std::arch::aarch64::*;

    let n = a.len();
    let mut dot = vdupq_n_f32(0.0);
    let mut i = 0;

    while i + 4 <= n {
        let va = vld1q_f32(a.as_ptr().add(i));
        let vb = vld1q_f32(b.as_ptr().add(i));
        dot = vaddq_f32(dot, vmulq_f32(va, vb));
        i += 4;
    }

    let mut final_dot = vaddvq_f32(dot);

    while i < n {
        final_dot += a[i] * b[i];
        i += 1;
    }

    -final_dot
}

// ========================================================================
// 浼樺厛闃熷垪杈呭姪绫诲瀷锛圚NSW 鍐呴儴浣跨敤锛?// ========================================================================

/// 鏈€澶у爢鑺傜偣锛堣窛绂绘渶澶у湪椤讹級锛岀敤浜?result 闆嗗悎锛屼繚鐣欐渶杩戠殑 ef 涓?#[derive(Debug, Clone, Copy)]
pub(crate) struct DistNode {
    pub(crate) dist: f32,
    pub(crate) node_id: u32,
}

impl PartialEq for DistNode {
    fn eq(&self, o: &Self) -> bool {
        self.dist == o.dist && self.node_id == o.node_id
    }
}
impl Eq for DistNode {}
impl PartialOrd for DistNode {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for DistNode {
    fn cmp(&self, o: &Self) -> Ordering {
        // 姝ｅ簭锛氬ぇ璺濈 鈫?澶?Ord 鈫?鍫嗛《銆俻op 杩斿洖鏈€杩滆窛绂汇€?        self.dist
            .partial_cmp(&o.dist)
            .unwrap_or(Ordering::Equal)
            .then_with(|| self.node_id.cmp(&o.node_id))
    }
}

/// 鏈€灏忓爢鑺傜偣锛堣窛绂绘渶灏忓湪椤讹級锛岀敤浜庡€欓€夐泦鍚堬紝浼樺厛鎺㈢储鏈€杩戦偦
#[derive(Debug, Clone, Copy)]
pub(crate) struct DistNodeMin {
    pub(crate) dist: f32,
    pub(crate) node_id: u32,
}

impl PartialEq for DistNodeMin {
    fn eq(&self, o: &Self) -> bool {
        self.dist == o.dist && self.node_id == o.node_id
    }
}
impl Eq for DistNodeMin {}
impl PartialOrd for DistNodeMin {
    fn partial_cmp(&self, o: &Self) -> Option<Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for DistNodeMin {
    fn cmp(&self, o: &Self) -> Ordering {
        // 鍙嶅簭锛氬皬璺濈 鈫?澶?Ord 鈫?鍫嗛《銆俻op 杩斿洖鏈€杩戣窛绂汇€?        o.dist
            .partial_cmp(&self.dist)
            .unwrap_or(Ordering::Equal)
            .then_with(|| o.node_id.cmp(&self.node_id))
    }
}
