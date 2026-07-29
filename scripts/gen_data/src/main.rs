//! 高性能 CSV 测试数据生成器（独立工具，不依赖主 crate）
//! 用法: gen_data [行数] [输出路径] [随机种子]
//! 默认: 100_000_000 行 → data_100m.txt

use std::fs::File;
use std::io::{BufWriter, Write};
use std::time::Instant;

// ─────────────────────────── SplitMix64 PRNG (零依赖, 极快) ───────────────────────────
struct Rng(u64);
impl Rng {
    #[inline]
    fn new(seed: u64) -> Self {
        Rng(seed)
    }
    #[inline]
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E3779B97F4A7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
        z ^ (z >> 31)
    }
    #[inline]
    fn below(&mut self, n: usize) -> usize {
        if n == 0 {
            return 0;
        }
        (self.next_u64() % n as u64) as usize
    }
    #[inline]
    fn flag(&mut self) -> bool {
        self.next_u64() & 1 == 1
    }
}

// ─────────────────────────── 字符串池 ───────────────────────────
const NAMES: &[&str] = &[
    "Alice", "Bob", "Charlie", "Diana", "Eve", "Frank", "Grace", "Henry", "Ivy", "Jack",
    "Karen", "Leo", "Mia", "Nick", "Olivia", "Peter", "Quinn", "Ruby", "Sam", "Tom",
    "Uma", "Victor", "Wendy", "Xander", "Yvonne", "Zack", "Ada", "Linus", "Alan", "Grace",
];
const CITIES: &[&str] = &[
    "Beijing", "Shanghai", "Shenzhen", "Hangzhou", "Guangzhou", "Chengdu", "Nanjing",
    "Wuhan", "Xi'an", "Suzhou", "Tianjin", "Chongqing", "Qingdao", "Dalian", "Xiamen",
];
const COUNTRIES: &[&str] = &[
    "CN", "US", "JP", "KR", "GB", "DE", "FR", "SG", "CA", "AU",
];
const CATEGORIES: &[&str] = &[
    "electronics", "books", "clothing", "food", "toys", "sports", "tools",
    "beauty", "home", "office", "garden", "industrial",
];
const DEVICES: &[&str] = &["iOS", "Android", "Web", "Windows", "macOS", "Linux"];
const STATUSES: &[&str] = &["active", "inactive", "pending", "banned"];
const DOMAINS: &[&str] = &[
    "gmail.com", "outlook.com", "yahoo.com", "163.com", "qq.com",
    "icloud.com", "proton.me", "foxmail.com",
];
const HEX: &[u8; 16] = b"0123456789abcdef";

// ─────────────────────────── 工具: 整数/定点数写入 (无分配) ───────────────────────────
#[inline]
fn push_u64(buf: &mut String, mut n: u64) {
    if n == 0 {
        buf.push('0');
        return;
    }
    let mut tmp = [0u8; 20];
    let mut pos = 20;
    while n > 0 {
        pos -= 1;
        tmp[pos] = b'0' + (n % 10) as u8;
        n /= 10;
    }
    // SAFETY: 仅写入 ASCII 字节
    buf.push_str(std::str::from_utf8(&tmp[pos..20]).unwrap());
}

#[inline]
fn push_i64(buf: &mut String, n: i64) {
    if n < 0 {
        buf.push('-');
        push_u64(buf, n.unsigned_abs());
    } else {
        push_u64(buf, n as u64);
    }
}

/// 写入定点小数: value = raw / 10^digits, 例如 raw=8542,digits=2 → "85.42"
#[inline]
fn push_fixed(buf: &mut String, raw: u64, digits: u32) {
    let scale = 10u64.pow(digits);
    push_u64(buf, raw / scale);
    buf.push('.');
    let frac = raw % scale;
    // 补前导零
    let mut tmp = [b'0'; 16];
    let mut pos = 16;
    let mut f = frac;
    for _ in 0..digits {
        pos -= 1;
        tmp[pos] = b'0' + (f % 10) as u8;
        f /= 10;
    }
    buf.push_str(std::str::from_utf8(&tmp[16 - digits as usize..16]).unwrap());
}

#[inline]
fn push_hex16(buf: &mut String, rng: &mut Rng) {
    // 16 个十六进制字符 (= 8 字节随机)
    let mut s = [0u8; 16];
    let v0 = rng.next_u64();
    let v1 = rng.next_u64();
    for i in 0..8 {
        s[i] = HEX[((v0 >> (i * 4)) & 0xF) as usize];
        s[8 + i] = HEX[((v1 >> (i * 4)) & 0xF) as usize];
    }
    buf.push_str(std::str::from_utf8(&s).unwrap());
}

// ─────────────────────────── 日期池 (2020-01-01 .. 2024-12-31) ───────────────────────────
fn build_date_pool() -> Vec<String> {
    // Howard Hinnant days→civil 算法
    fn to_ymd(days: i64) -> (i32, u32, u32) {
        let z = days + 719468;
        let era = if z >= 0 { z } else { z - 146096 } / 146097;
        let doe = z - era * 146097;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let y = yoe + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
        let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
        let year = (if m <= 2 { y + 1 } else { y }) as i32;
        (year, m, d)
    }
    // 2020-01-01 = day 18262 (自 1970-01-01)
    let mut pool = Vec::with_capacity(1826);
    let mut d = 18262;
    loop {
        let (y, m, day) = to_ymd(d);
        pool.push(format!("{y:04}-{m:02}-{day:02}"));
        d += 1;
        if y == 2024 && m == 12 && day == 31 {
            break;
        }
    }
    pool
}

// ─────────────────────────── main ───────────────────────────
fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let total: u64 = args
        .get(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(100_000_000);
    let path = args.get(2).cloned().unwrap_or_else(|| "data_100m.txt".into());
    let seed: u64 = args
        .get(3)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0xDEAD_BEEF_CAFE_1234);

    println!("=== CSV 测试数据生成器 ===");
    println!("行数目标 : {}", total);
    println!("输出文件 : {}", path);
    println!("随机种子 : {:#x}", seed);
    println!("属性列数 : 20 (含表头)");
    println!();

    let dates = build_date_pool();
    let n_dates = dates.len();

    let file = File::create(&path)?;
    // 16 MB 写缓冲，最大化顺序写吞吐
    let mut w = BufWriter::with_capacity(16 * 1024 * 1024, file);

    // 表头
    w.write_all(b"id,user_id,age,score,price,balance,quantity,rating,weight,is_active,is_vip,status,name,email,city,country,category,device,created_date,signature\n")?;

    let mut rng = Rng::new(seed);
    let mut buf = String::with_capacity(256);
    let start = Instant::now();
    let report_step = 5_000_000u64;

    for i in 1..=total {
        buf.clear();

        // 1. id (递增)
        push_u64(&mut buf, i);
        buf.push(',');
        // 2. user_id
        push_u64(&mut buf, 10000 + rng.next_u64() % 99_999_899);
        buf.push(',');
        // 3. age
        push_u64(&mut buf, 1 + rng.next_u64() % 120);
        buf.push(',');
        // 4. score (0.00-99.99)
        push_fixed(&mut buf, rng.next_u64() % 10000, 2);
        buf.push(',');
        // 5. price (0.00-9999.99)
        push_fixed(&mut buf, rng.next_u64() % 1_000_000, 2);
        buf.push(',');
        // 6. balance (-1_000_000 .. 1_000_000)
        push_i64(&mut buf, (rng.next_u64() % 2_000_001) as i64 - 1_000_000);
        buf.push(',');
        // 7. quantity (1..10000)
        push_u64(&mut buf, 1 + rng.next_u64() % 9999);
        buf.push(',');
        // 8. rating (0.0-5.0, 1位小数)
        push_fixed(&mut buf, rng.next_u64() % 51, 1);
        buf.push(',');
        // 9. weight_grams (1..100000)
        push_u64(&mut buf, 1 + rng.next_u64() % 100_000);
        buf.push(',');
        // 10. is_active
        buf.push_str(if rng.flag() { "true" } else { "false" });
        buf.push(',');
        // 11. is_vip
        buf.push_str(if rng.flag() { "true" } else { "false" });
        buf.push(',');
        // 12. status
        buf.push_str(STATUSES[rng.below(STATUSES.len())]);
        buf.push(',');
        // 13. name
        buf.push_str(NAMES[rng.below(NAMES.len())]);
        buf.push(',');
        // 14. email = user<uid>@<domain>
        buf.push_str("user");
        push_u64(&mut buf, rng.next_u64() % 999_999);
        buf.push('@');
        buf.push_str(DOMAINS[rng.below(DOMAINS.len())]);
        buf.push(',');
        // 15. city
        buf.push_str(CITIES[rng.below(CITIES.len())]);
        buf.push(',');
        // 16. country
        buf.push_str(COUNTRIES[rng.below(COUNTRIES.len())]);
        buf.push(',');
        // 17. category
        buf.push_str(CATEGORIES[rng.below(CATEGORIES.len())]);
        buf.push(',');
        // 18. device
        buf.push_str(DEVICES[rng.below(DEVICES.len())]);
        buf.push(',');
        // 19. created_date
        buf.push_str(&dates[rng.below(n_dates)]);
        buf.push(',');
        // 20. signature (16 hex chars)
        push_hex16(&mut buf, &mut rng);

        buf.push('\n');
        w.write_all(buf.as_bytes())?;

        if i % report_step == 0 {
            w.flush()?;
            let elapsed = start.elapsed().as_secs_f64().max(0.001);
            let rate = i as f64 / elapsed;
            let eta = ((total - i) as f64 / rate).max(0.0);
            println!(
                "  进度 {:>10} / {} ({:5.1}%) | {:>7.0} 行/秒 | ETA {:.0}s",
                i,
                total,
                i as f64 / total as f64 * 100.0,
                rate,
                eta
            );
        }
    }
    w.flush()?;
    w.into_inner()?.sync_all()?;

    let elapsed = start.elapsed();
    let secs = elapsed.as_secs_f64().max(0.001);
    let bytes = std::fs::metadata(&path)?.len();
    println!();
    println!("=== 完成 ===");
    println!("总行数   : {} (含表头 {} 行)", total, total + 1);
    println!("耗时     : {:.2}s", secs);
    println!("速率     : {:.0} 行/秒", total as f64 / secs);
    println!("文件大小 : {:.2} GB ({:.0} 字节)", bytes as f64 / 1_073_741_824.0, bytes);
    println!("文件路径 : {}", std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone().into()).display());
    Ok(())
}
