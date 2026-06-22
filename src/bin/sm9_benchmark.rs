//! SM9 性能基准测试
//!
//! 用法: cargo run --release --bin sm9_benchmark [iterations]
//! 输出: sm9_bench_result.txt

use pks_db::crypto::ec::{EcPoint, Sm9Curve};
use pks_db::crypto::field::Fp;
use pks_db::crypto::sm9::{sm9_pairing, sm9_unwrap, sm9_wrap, Sm9MasterKey, Sm9Signature};
use std::io::Write;
use std::time::Instant;

const DEFAULT_ITER: u32 = 10;

fn main() {
    let iters: u32 = std::env::args()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(DEFAULT_ITER);

    // 每次打开文件用 append+truncate(before init) 或 create
    let mut f = std::fs::File::create("sm9_bench_result.txt").expect("can't create file");

    macro_rules! p {
        ($($arg:tt)*) => {{
            let _ = writeln!(f, $($arg)*);
            let _ = f.flush();
        }};
    }

    p!("=== PKS-DB SM9 benchmark (iters={}) ===", iters);
    p!("");

    // Init
    let master = Sm9MasterKey::generate().expect("master key");
    let uid = b"benchmark@sm9.test";
    let ukey = master.generate_user_key(uid).expect("user key");
    let msg = b"SM9 performance benchmark";
    let klen: usize = 32;

    // 1. 主密钥生成
    bench(
        "主密钥生成",
        iters,
        || Sm9MasterKey::generate().ok(),
        &mut f,
    );

    // 2. 用户密钥派生
    {
        let m = &master;
        bench(
            "用户密钥派生",
            iters,
            || m.generate_user_key(uid).ok(),
            &mut f,
        );
    }

    // 3. 签名
    let mut sig: Option<Sm9Signature> = None;
    {
        let mut ok = 0u32;
        let mut durs = Vec::new();
        for _ in 0..iters {
            let t0 = Instant::now();
            if let Ok(s) = Sm9Signature::sign(&ukey, msg) {
                durs.push(t0.elapsed());
                ok += 1;
                sig = Some(s);
            }
        }
        write_row(&mut f, "签名", &durs, ok, iters);
    }

    // 4. 验签
    if let Some(ref s) = sig {
        let mp = &master.master_public;
        let sc = s.clone();
        bench(
            "验签",
            iters,
            || Some(Sm9Signature::verify(mp, uid, msg, &sc)),
            &mut f,
        );
    } else {
        p!("验签 SKIP");
    }

    // 5. 加密
    let mut enc: Option<Vec<u8>> = None;
    {
        let mut ok = 0u32;
        let mut durs = Vec::new();
        for _ in 0..iters {
            let t0 = Instant::now();
            if let Ok((_, e)) = sm9_wrap(&master.master_public, uid, klen) {
                durs.push(t0.elapsed());
                ok += 1;
                enc = Some(e);
            }
        }
        write_row(&mut f, "加密(wrap)", &durs, ok, iters);
    }

    // 6. 解密
    if let Some(ref e) = enc {
        let mp = &master.master_public;
        let ec = e.clone();
        bench_val(
            "解密(unwrap)",
            iters,
            &ec,
            |d| sm9_unwrap(mp, d, klen, uid).ok(),
            &mut f,
        );
    } else {
        p!("解密(unwrap) SKIP");
    }

    // 7. R-ate 配对
    {
        let curve = Sm9Curve::params();
        let g1 = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));
        let g2 = pks_db::crypto::sm9::g2::g2_generator(&curve);
        let c = &curve;
        let g1r = &g1;
        let g2r = &g2;
        bench(
            "R-ate配对",
            iters,
            || {
                sm9_pairing(g1r, g2r, c);
                Some(true)
            },
            &mut f,
        );
    }

    p!("");
    p!("Done.");
    drop(f);
    eprintln!("Done. See sm9_bench_result.txt");
}

fn bench<F, T>(name: &str, iters: u32, mut f: F, out: &mut std::fs::File)
where
    F: FnMut() -> Option<T>,
{
    let mut ok = 0u32;
    let mut durs = Vec::new();
    for _ in 0..iters {
        let t0 = Instant::now();
        if f().is_some() {
            durs.push(t0.elapsed());
            ok += 1;
        }
    }
    write_row(out, name, &durs, ok, iters);
}

fn bench_val<F, T, V>(name: &str, iters: u32, val: &V, mut f: F, out: &mut std::fs::File)
where
    F: FnMut(&V) -> Option<T>,
{
    let mut ok = 0u32;
    let mut durs = Vec::new();
    for _ in 0..iters {
        let t0 = Instant::now();
        if f(val).is_some() {
            durs.push(t0.elapsed());
            ok += 1;
        }
    }
    write_row(out, name, &durs, ok, iters);
}

fn write_row(
    out: &mut std::fs::File,
    name: &str,
    durs: &[std::time::Duration],
    ok: u32,
    total: u32,
) {
    if durs.is_empty() {
        let _ = writeln!(out, "{}: {}/{} (no samples)", name, ok, total);
        let _ = out.flush();
        eprintln!("  {}: SKIP", name);
        return;
    }
    let mut vals: Vec<f64> = durs.iter().map(|d| d.as_secs_f64() * 1000.0).collect();
    vals.sort_unstable_by(|a, b| a.partial_cmp(b).unwrap());
    let n = vals.len();
    let sum: f64 = vals.iter().sum();
    let avg = sum / n as f64;
    let med = if n.is_multiple_of(2) {
        (vals[n / 2 - 1] + vals[n / 2]) / 2.0
    } else {
        vals[n / 2]
    };
    let min = vals[0];
    let max = vals[n - 1];

    let _ = writeln!(
        out,
        "{}: med={:.1}ms avg={:.1}ms min={:.1}ms max={:.1}ms {}/{}",
        name, med, avg, min, max, ok, total
    );
    let _ = out.flush();
    eprintln!(
        "  {}: med={:.1}ms avg={:.1}ms min={:.1}ms max={:.1}ms {}/{}",
        name, med, avg, min, max, ok, total
    );
}
