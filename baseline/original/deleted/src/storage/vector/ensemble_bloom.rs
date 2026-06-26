// ========================================================================
// Ensemble Learned Bloom Filter (ICML 2025)
// - 澶氫釜灏忔ā鍨嬩唬鏇夸竴涓ぇ妯″瀷锛屽亣闃虫€х巼鏄捐憲闄嶄綆
// - 鐢ㄤ簬 membership testing 鍔犻€?//
// Lethe 鍙鎬ф寔缁涔?(KDD 2026)
// - 鍙鎬ф劅鐭ョ殑鍦ㄧ嚎鎸佺画瀛︿範
// - 璁惧绔?AI锛氭棫鐭ヨ瘑涓嶈鏂扮煡璇嗚鐩?// - 涓?MAML 浜掕ˉ锛歁AML 鏄揩閫熼€傚簲锛孡ethe 鏄槻姝㈤仐蹇?//
// 璁捐鍘熷垯锛氱函 Rust锛岄浂澶栭儴渚濊禆锛屽祵鍏ュ紡鍙嬪ソ
// ========================================================================

use std::collections::HashMap;

// ========================================================================
// 妯″潡 1: Ensemble Learned Bloom Filter (ICML 2025)
// ========================================================================

/// 鍗曚釜瀛︿範鍨嬮瑷€鍣?#[derive(Debug, Clone)]
struct LearnedOracle {
    /// 鏉冮噸鍚戦噺
    weights: Vec<f32>,
    /// 鍋忕疆
    bias: f32,
    /// 闃堝€?    threshold: f32,
}

impl LearnedOracle {
    fn new(dim: usize) -> Self {
        let scale = (2.0 / dim as f32).sqrt();
        Self {
            weights: (0..dim).map(|i| ((i * 31 + 7) % 100) as f32 / 100.0 * scale).collect(),
            bias: 0.0,
            threshold: 0.5,
        }
    }

    fn predict(&self, features: &[f32]) -> f32 {
        let dim = self.weights.len().min(features.len());
        let sum: f32 = self.weights[..dim].iter()
            .zip(features[..dim].iter())
            .map(|(w, f)| w * f)
            .sum();
        1.0 / (1.0 + (-(sum + self.bias)).exp()) // sigmoid
    }

    fn is_member(&self, features: &[f32]) -> bool {
        self.predict(features) >= self.threshold
    }
}

/// Ensemble Learned Bloom Filter
///
/// 鏍稿績鎬濇兂锛圛CML 2025锛夛細
/// - 浣跨敤澶氫釜灏忕殑瀛︿範棰勮█鍣紙oracle锛変唬鏇垮崟涓ぇ棰勮█鍣?/// - 姣忎釜 oracle 鐙珛鍒ゆ柇 membership
/// - 鍙栧鏁版姇绁ㄥ喅瀹氭渶缁堢粨鏋?/// - 鍋囬槼鎬х巼鏄捐憲闄嶄綆锛屽悓鏃朵繚鎸佺┖闂寸揣鍑?pub struct EnsembleLearnedBloomFilter {
    /// 澶氫釜瀛︿範棰勮█鍣?    oracles: Vec<LearnedOracle>,
    /// 澶囦唤甯冮殕杩囨护鍣紙澶勭悊 oracle 鍋囬槾鎬э級
    backup_bits: Vec<u64>,
    /// 澶囦唤甯冮殕杩囨护鍣ㄥぇ灏忥紙bits锛?    backup_size: usize,
    /// 鐗瑰緛缁村害
    feature_dim: usize,
    /// 宸茬煡姝ｄ緥闆嗗悎锛堢敤浜?oracle 璁粌锛?    positive_set: Vec<Vec<f32>>,
}

impl EnsembleLearnedBloomFilter {
    pub fn new(feature_dim: usize, num_oracles: usize, backup_bits_count: usize) -> Self {
        let backup_size = (backup_bits_count + 63) / 64;
        Self {
            oracles: (0..num_oracles).map(|_| LearnedOracle::new(feature_dim)).collect(),
            backup_bits: vec![0; backup_size],
            backup_size: backup_bits_count,
            feature_dim,
            positive_set: Vec::new(),
        }
    }

    /// 鎻掑叆鍏冪礌
    pub fn insert(&mut self, features: &[f32]) {
        self.positive_set.push(features.to_vec());

        // 鏇存柊澶囦唤甯冮殕杩囨护鍣?        let hash = self.hash_features(features);
        let bit_idx = (hash as usize) % self.backup_size;
        self.backup_bits[bit_idx / 64] |= 1 << (bit_idx % 64);
    }

    /// 鏌ヨ鍏冪礌鏄惁鍦ㄩ泦鍚堜腑
    ///
    /// 杩斿洖 true = 鍙兘鍦ㄩ泦鍚堜腑锛堝彲鑳芥湁鍋囬槼鎬э級
    /// 杩斿洖 false = 涓€瀹氫笉鍦ㄩ泦鍚堜腑
    pub fn contains(&self, features: &[f32]) -> bool {
        // 1. Ensemble 鎶曠エ
        let votes: usize = self.oracles.iter()
            .map(|oracle| oracle.is_member(features) as usize)
            .sum();

        // 澶氭暟鎶曠エ
        let majority = votes > self.oracles.len() / 2;
        if !majority {
            // Oracle 璇翠笉鍦?鈫?妫€鏌ュ浠藉竷闅嗚繃婊ゅ櫒
            let hash = self.hash_features(features);
            let bit_idx = (hash as usize) % self.backup_size;
            let word = self.backup_bits.get(bit_idx / 64).copied().unwrap_or(0);
            return (word >> (bit_idx % 64)) & 1 == 1;
        }

        true
    }

    /// 鍦ㄧ嚎璁粌 oracle
    pub fn train_oracles(&mut self, negatives: &[Vec<f32>]) {
        let lr = 0.01;
        for oracle in &mut self.oracles {
            // 姝ｄ緥璁粌
            for pos in &self.positive_set {
                let pred = oracle.predict(pos);
                let error = 1.0 - pred; // 鐩爣 = 1
                let dim = oracle.weights.len().min(pos.len());
                for i in 0..dim {
                    oracle.weights[i] += lr * error * pos[i];
                }
                oracle.bias += lr * error;
            }

            // 璐熶緥璁粌
            for neg in negatives {
                let pred = oracle.predict(neg);
                let error = 0.0 - pred; // 鐩爣 = 0
                let dim = oracle.weights.len().min(neg.len());
                for i in 0..dim {
                    oracle.weights[i] += lr * error * neg[i];
                }
                oracle.bias += lr * error;
            }
        }
    }

    fn hash_features(&self, features: &[f32]) -> u64 {
        let mut hash: u64 = 14695981039346656037;
        for &f in features {
            let bytes = f.to_le_bytes();
            for &b in &bytes {
                hash ^= b as u64;
                hash = hash.wrapping_mul(1099511628211);
            }
        }
        hash
    }
}

// ========================================================================
// 妯″潡 2: Lethe 鍙鎬ф寔缁涔?(KDD 2026)
// ========================================================================

/// 鐭ヨ瘑鍗曞厓
#[derive(Debug, Clone)]
struct KnowledgeUnit {
    /// 浠诲姟鏍囪瘑
    task_id: String,
    /// 鐭ヨ瘑鍚戦噺
    weights: Vec<f32>,
    /// 閲嶈鎬у垎鏁帮紙楂橀噸瑕佹€?鈫?涓嶅鏄撹瑕嗙洊锛?    importance: f32,
    /// 鏈€鍚庤闂椂闂?    last_access: u64,
    /// 璁块棶娆℃暟
    access_count: u64,
}

/// Lethe 鍙鎬ф寔缁涔犲櫒
///
/// 鏍稿績鎬濇兂锛圞DD 2026锛夛細
/// - 缁存姢澶氫釜鐭ヨ瘑鍗曞厓锛屾瘡涓搴斾竴涓凡瀛︿範鐨勪换鍔?/// - 瀛︿範鏂颁换鍔℃椂锛屼繚鎶ら珮閲嶈鎬х殑鏃х煡璇嗕笉琚鐩?/// - "涓诲姩閬楀繕"浣庨噸瑕佹€х殑鏃х煡璇嗭紝涓烘柊鐭ヨ瘑鑵惧嚭绌洪棿
/// - 涓?MAML 浜掕ˉ锛歁AML 蹇€熼€傚簲锛孡ethe 闃叉鐏鹃毦鎬ч仐蹇?pub struct LetheContinualLearner {
    /// 鐭ヨ瘑搴?    knowledge_units: Vec<KnowledgeUnit>,
    /// 鏈€澶х煡璇嗗崟鍏冩暟
    max_units: usize,
    /// 鍙鎬ч槇鍊硷紙浣庝簬姝ゅ€肩殑鏃х煡璇嗗彲浠ヨ瑕嗙洊锛?    plasticity_threshold: f32,
    /// 鐭ヨ瘑钂搁寮哄害
    distill_strength: f32,
    /// 褰撳墠鏃堕棿姝?    time_step: u64,
}

impl Default for LetheContinualLearner {
    fn default() -> Self {
        Self {
            knowledge_units: Vec::new(),
            max_units: 100,
            plasticity_threshold: 0.3,
            distill_strength: 0.5,
            time_step: 0,
        }
    }
}

impl LetheContinualLearner {
    pub fn new() -> Self { Self::default() }

    /// 瀛︿範鏂颁换鍔★紙甯︾煡璇嗕繚鎶わ級
    pub fn learn_task(&mut self, task_id: &str, features: &[f32], target: f32) {
        self.time_step += 1;

        // 1. 妫€鏌ユ槸鍚﹀凡鏈夎浠诲姟鐨勭煡璇?        if let Some(unit) = self.knowledge_units.iter_mut().find(|u| u.task_id == task_id) {
            // 鏇存柊鐜版湁鐭ヨ瘑
            let lr = 0.1;
            for (w, &f) in unit.weights.iter_mut().zip(features.iter()) {
                let pred = *w * f;
                let error = target - pred;
                *w += lr * error * f;
            }
            unit.access_count += 1;
            unit.last_access = self.time_step;
            unit.importance = (unit.access_count as f32).ln().max(0.1);
            return;
        }

        // 2. 鏂颁换鍔★細鍒涘缓鐭ヨ瘑鍗曞厓
        let new_unit = KnowledgeUnit {
            task_id: task_id.to_string(),
            weights: features.to_vec(),
            importance: 0.5,
            last_access: self.time_step,
            access_count: 1,
        };

        // 3. 濡傛灉鐭ヨ瘑搴撴湭婊★紝鐩存帴娣诲姞
        if self.knowledge_units.len() < self.max_units {
            self.knowledge_units.push(new_unit);
            return;
        }

        // 4. 鐭ヨ瘑搴撳凡婊?鈫?鐭ヨ瘑钂搁 + 涓诲姩閬楀繕
        // 鎵惧埌鏈€浣庨噸瑕佹€х殑鏃х煡璇?        let min_idx = self.knowledge_units.iter()
            .enumerate()
            .filter(|(_, u)| u.importance < self.plasticity_threshold)
            .min_by(|(_, a), (_, b)| a.importance.partial_cmp(&b.importance).unwrap_or(std::cmp::Ordering::Equal))
            .map(|(i, _)| i);

        if let Some(idx) = min_idx {
            // 钂搁锛氫繚鐣欓儴鍒嗘棫鐭ヨ瘑
            let old = &self.knowledge_units[idx];
            let mut distilled = new_unit;
            for (i, w) in distilled.weights.iter_mut().enumerate() {
                if i < old.weights.len() {
                    // 50% 鏂扮煡璇?+ 50% 鏃х煡璇?                    *w = *w * (1.0 - self.distill_strength) + old.weights[i] * self.distill_strength;
                }
            }
            self.knowledge_units[idx] = distilled;
        } else {
            // 鎵€鏈夋棫鐭ヨ瘑閮藉緢閲嶈 鈫?鎵炬渶涓嶅父鐢ㄧ殑
            let lru_idx = self.knowledge_units.iter()
                .enumerate()
                .min_by_key(|(_, u)| u.last_access)
                .map(|(i, _)| i);
            if let Some(idx) = lru_idx {
                self.knowledge_units[idx] = new_unit;
            }
        }
    }

    /// 浣跨敤宸叉湁鐭ヨ瘑棰勬祴
    pub fn predict(&mut self, task_id: &str, features: &[f32]) -> Option<f32> {
        let unit = self.knowledge_units.iter_mut().find(|u| u.task_id == task_id)?;
        unit.last_access = self.time_step;
        unit.access_count += 1;

        let dim = unit.weights.len().min(features.len());
        let pred: f32 = unit.weights[..dim].iter()
            .zip(features[..dim].iter())
            .map(|(w, f)| w * f)
            .sum();
        Some(pred)
    }

    /// 鑾峰彇鐭ヨ瘑搴撶粺璁?    pub fn stats(&self) -> (usize, usize, f32) {
        let total = self.knowledge_units.len();
        let active = self.knowledge_units.iter()
            .filter(|u| u.importance >= self.plasticity_threshold)
            .count();
        let avg_importance = if total > 0 {
            self.knowledge_units.iter().map(|u| u.importance).sum::<f32>() / total as f32
        } else {
            0.0
        };
        (total, active, avg_importance)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ensemble_bloom() {
        let mut bf = EnsembleLearnedBloomFilter::new(4, 3, 1024);

        // 鎻掑叆鍏冪礌
        bf.insert(&[1.0, 0.0, 0.0, 0.0]);
        bf.insert(&[0.0, 1.0, 0.0, 0.0]);

        // 鏌ヨ宸叉彃鍏ョ殑
        assert!(bf.contains(&[1.0, 0.0, 0.0, 0.0]));
        assert!(bf.contains(&[0.0, 1.0, 0.0, 0.0]));
    }

    #[test]
    fn test_lethe() {
        let mut lethe = LetheContinualLearner::new();

        // 瀛︿範浠诲姟 A
        lethe.learn_task("A", &vec![1.0, 0.0, 0.0], 0.8);
        lethe.learn_task("A", &vec![1.0, 0.0, 0.0], 0.9);

        // 瀛︿範浠诲姟 B
        lethe.learn_task("B", &vec![0.0, 1.0, 0.0], 0.6);

        // 棰勬祴
        let pred_a = lethe.predict("A", &vec![1.0, 0.0, 0.0]);
        assert!(pred_a.is_some());

        let (total, active, _) = lethe.stats();
        assert_eq!(total, 2);
        assert!(active <= total);
    }
}
