//! SM9 性能基准测试
//!
//! 用法: cargo run --release --bin sm9_benchmark [iterations]
//! 输出: sm9_bench_result.txt

use pks_db::crypto::big_int::U256;
use pks_db::crypto::ec::{EcPoint, Sm9Curve};
use pks_db::crypto::field::{Fp, montgomery};
use pks_db::crypto::sm9::{Sm9MasterKey, Sm9Session, Sm9Signature, sm9_pairing, sm9_unwrap};
use std::io::Write;
use std::time::Instant;

const DEFAULT_ITER: u32 = 10;

/// Build 标识：每次修改 benchmark 后递增，用于确认输出来自当前代码
const BENCH_BUILD_TAG: &str = "v5-montpair-20260624";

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

    // Build 标识：确认输出来自当前编译的 binary，而非旧 exe
    p!("=== PKS-DB SM9 benchmark (iters={}) ===", iters);
    p!("BENCH_BUILD_TAG: {}", BENCH_BUILD_TAG);
    p!("pkg_version: {}", env!("CARGO_PKG_VERSION"));
    p!(
        "arch: {} | os: {}",
        std::env::consts::ARCH,
        std::env::consts::OS
    );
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

        // Phase 3E：事务级重复验签缓存对比。
        // 踩坑记录：这里不会缓存签名结果，也不会跳过 pairing/final exponentiation；
        // 只复用同一事务内确定性的 H1(ID) 与 Q_ID=[H1]P2+Ppub，用于量化服务端重复 ID 场景收益。
        let mut session = Sm9Session::new(&master);
        let sc = s.clone();
        bench(
            "验签(Sm9Session重复ID)",
            iters,
            || Some(session.verify(uid, msg, &sc)),
            &mut f,
        );
        let stats = session.stats();
        let _ = writeln!(
            f,
            "Sm9Session stats: id_hits={} id_misses={}",
            stats.id_hits, stats.id_misses
        );
        let _ = f.flush();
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
            if let Ok((_, e)) = master.wrap_key(uid, klen) {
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

    // 7. R-ate 配对（旧路径：普通域 Fp12 Miller + final exp）
    {
        let curve = Sm9Curve::params();
        let g1 = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));
        let g2 = pks_db::crypto::sm9::g2::g2_generator(&curve);
        let c = &curve;
        let g1r = &g1;
        let g2r = &g2;
        bench(
            "R-ate配对(旧-普通域)",
            iters,
            || {
                sm9_pairing(g1r, g2r, c);
                Some(true)
            },
            &mut f,
        );
    }

    // 7b. 全链路 Montgomery 配对（验签真实热路径：multi-miller + 预计算 + cyclotomic_sqr）
    {
        let curve = Sm9Curve::params();
        let g1 = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));
        let g2 = pks_db::crypto::sm9::g2::g2_generator(&curve);
        let bench_fn = pks_db::crypto::sm9::bench_verify_pairing_mont;
        let c = &curve;
        let g1r = &g1;
        let g2r = &g2;
        bench(
            "配对(Mont全链路)",
            iters,
            || {
                bench_fn(g1r, g2r, g1r, g2r, c);
                Some(true)
            },
            &mut f,
        );
    }

    // 8. Fp 微基准：用于 Phase 3C 接入评估。
    // 踩坑记录：当前 Montgomery 路径是“语义正确优先基线”，内部用普通模乘表达 a·b·R⁻¹，
    // 不是最终 CIOS hot loop。这里的结果只用于判断“现在是否值得替换主路径”。
    bench_fp_micro(iters, &mut f);

    p!("");
    p!("Done.");
    drop(f);
    eprintln!("Done. See sm9_bench_result.txt");
}

fn bench_fp_micro(iters: u32, out: &mut std::fs::File) {
    let curve = Sm9Curve::params();
    let p = curve.p;
    let a = U256::new(
        0x0123_4567_89AB_CDEF,
        0xFEDC_BA98_7654_3210,
        0x0F0F_F0F0_AAAA_5555,
        0x1234_5678_9ABC_DEF0,
    );
    let b = U256::new(
        0x1111_2222_3333_4444,
        0x5555_6666_7777_8888,
        0x9999_AAAA_BBBB_CCCC,
        0x0DDD_EEEE_FFFF_0001,
    );
    let inner = 1_000u32;

    bench(
        "Fp Barrett mul x1000",
        iters,
        || {
            let mut acc = a;
            for _ in 0..inner {
                acc = montgomery::mul_mod_fast(&acc, &b, &p);
            }
            Some(acc)
        },
        out,
    );

    let am = montgomery::to_montgomery(&a, &p);
    let bm = montgomery::to_montgomery(&b, &p);
    bench(
        "Fp Montgomery semantic mul x1000",
        iters,
        || {
            let mut acc = am;
            for _ in 0..inner {
                acc = montgomery::montgomery_mul_cios(&acc, &bm, &p);
            }
            Some(montgomery::from_montgomery(&acc, &p))
        },
        out,
    );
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
    // total_cmp 对 NaN 也有全序，排序比较器不会 panic
    vals.sort_unstable_by(f64::total_cmp);
    let n = vals.len();
    let sum: f64 = vals.iter().sum();
    let avg = sum / n as f64;
    let med = if n.is_multiple_of(2) {
        (vals[n / 2 - 1] + vals[n / 2]) / 2.0
    } else {
        vals[n / 2]
    };
    let min = vals.first().copied().unwrap_or(0.0);
    let max = vals.last().copied().unwrap_or(0.0);

    let _ = writeln!(
        out,
        "{}: med={:.3}ms avg={:.3}ms min={:.3}ms max={:.3}ms {}/{}",
        name, med, avg, min, max, ok, total
    );
    let _ = out.flush();
    eprintln!(
        "  {}: med={:.3}ms avg={:.3}ms min={:.3}ms max={:.3}ms {}/{}",
        name, med, avg, min, max, ok, total
    );
}
