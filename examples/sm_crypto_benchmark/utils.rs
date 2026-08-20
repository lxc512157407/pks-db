use std::io::Write;
use std::time::Instant;

pub const BENCH_BUILD_TAG: &str = "v2-dual-mode-20260627";

pub fn bench_single<F, T>(name: &str, iters: u32, out: &mut std::fs::File, mut f: F)
where
    F: FnMut() -> T,
{
    let _ = f();
    let _ = f();

    let mut durs = Vec::new();
    for _ in 0..iters {
        let t0 = Instant::now();
        let _ = f();
        durs.push(t0.elapsed());
    }
    write_single_stats(out, name, &durs);
}

pub fn write_single_stats(out: &mut std::fs::File, name: &str, durs: &[std::time::Duration]) {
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
        "{}: med={:.3}ms avg={:.3}ms min={:.3}ms max={:.3}ms",
        name, med, avg, min, max
    );
    let _ = out.flush();
    eprintln!("  {}: med={:.3}ms avg={:.3}ms", name, med, avg);
}

pub fn bench_batch<F>(name: &str, ops_per_batch: u32, out: &mut std::fs::File, mut f: F)
where
    F: FnMut(),
{
    for _ in 0..5 {
        f();
    }

    let t0 = Instant::now();
    for _ in 0..ops_per_batch {
        f();
    }
    let elapsed = t0.elapsed();
    let ops_per_sec = ops_per_batch as f64 / elapsed.as_secs_f64();
    let per_op_us = elapsed.as_secs_f64() * 1_000_000.0 / ops_per_batch as f64;

    let _ = writeln!(
        out,
        "{}: ops={} total={:.3}ms ops/sec={:.1} per_op={:.1}us",
        name,
        ops_per_batch,
        elapsed.as_secs_f64() * 1000.0,
        ops_per_sec,
        per_op_us
    );
    let _ = out.flush();
    eprintln!(
        "  {}: {:.1} ops/sec ({} ops in {:.3}ms)",
        name,
        ops_per_sec,
        ops_per_batch,
        elapsed.as_secs_f64() * 1000.0
    );
}
