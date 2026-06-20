// 鏁版嵁缁撴瀯瀹氫箟銆佹暟鎹姞杞姐€佸伐鍏峰嚱鏁?
use std::fs;
use std::io::{BufRead, BufReader};

// ========================================================================
// 娴嬭瘯鏁版嵁琛?// ========================================================================

#[derive(Debug, Clone)]
pub struct TestRow {
    pub id: i64,
    pub name: String,
    pub score: f64,
    pub age: i64,
    pub city: String,
}

/// 浠?test_data_500w.txt 鍔犺浇娴嬭瘯鏁版嵁锛屾渶澶?limit 琛?pub fn load_test_data(limit: usize) -> Vec<TestRow> {
    let path = "test_data_500w.txt";
    let file = fs::File::open(path).expect("test_data_500w.txt not found in current dir");
    let reader = BufReader::new(file);
    let mut rows = Vec::with_capacity(limit);
    let mut count = 0;

    for line in reader.lines().skip(1) {
        if count >= limit {
            break;
        }
        if let Ok(line) = line {
            let parts: Vec<&str> = line.split(',').collect();
            if parts.len() == 5 {
                rows.push(TestRow {
                    id: parts[0].parse().unwrap_or(0),
                    name: parts[1].to_string(),
                    score: parts[2].parse().unwrap_or(0.0),
                    age: parts[3].parse().unwrap_or(0),
                    city: parts[4].to_string(),
                });
                count += 1;
            }
        }
    }
    rows
}

// ========================================================================
// 鍩哄噯娴嬭瘯缁撴灉
// ========================================================================

#[derive(Debug, Clone)]
pub struct BenchResult {
    pub name: String,
    pub data_size: usize,
    pub duration_ms: u64,
    pub ops_per_sec: f64,
    pub extra_info: String,
}

// ========================================================================
// 鏍煎紡鍖栧伐鍏峰嚱鏁?// ========================================================================

/// 鏍煎紡鍖栨暟鎹妯★紙濡?1.0M, 500K锛?pub fn fmt_size(n: usize) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{}K", n / 1_000)
    } else {
        format!("{}", n)
    }
}

/// 鏍煎紡鍖栧悶鍚愰噺锛堝 1.5M, 200.0K锛?pub fn fmt_ops(ops: f64) -> String {
    if ops >= 1_000_000.0 {
        format!("{:.1}M", ops / 1_000_000.0)
    } else if ops >= 1_000.0 {
        format!("{:.1}K", ops / 1_000.0)
    } else {
        format!("{:.0}", ops)
    }
}

// ========================================================================
// 绠€鏄撻殢鏈烘暟鐢熸垚鍣紙閬垮厤澶栭儴渚濊禆锛?// ========================================================================

/// 鐢熸垚 [0, 2) 涔嬮棿鐨勪吉闅忔満 f32
pub fn rand_simple() -> f32 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    ((seed.wrapping_mul(1103515245).wrapping_add(12345)) % (1 << 31)) as f32 / (1 << 30) as f32
}

/// 鐢熸垚浼殢鏈?i64
pub fn rand_i64() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos() as u64;
    ((seed.wrapping_mul(1103515245).wrapping_add(12345)) % (1 << 63)) as i64
}

/// 鐢熸垚 [-1, 1] 涔嬮棿鐨勪吉闅忔満 f64
pub fn rand_f64() -> f64 {
    (rand_i64() as f64) / (i64::MAX as f64)
}
