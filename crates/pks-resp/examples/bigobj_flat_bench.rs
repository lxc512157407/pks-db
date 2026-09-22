//! plan47 W3 大对象验证：1 万元素 hash/zset 的点操作复杂度对比。
//! 混合存储（hset_mixed/zadd_mixed）应为 O(1)——耗时与对象规模无关；
//! 旧整读写（hash_load+hash_store）为 O(N)——耗时随规模线性。
//! plan56 W0 扩枚举轴基线：zset 枚举/范围读（zset_load_view 快路径 +
//! 脏态合并读双口径），产出 PAX 化立项的动机量化与阈值校准数据。
//! 输出 RESULT 行供 external_comparison 引用。

use pks_bitcask::bitcask::engine::PksEngine;
use pks_resp::structures::StructureIo;
use std::time::Instant;

fn bench_hset_update(n: usize) -> (f64, f64) {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };
    // 建 n field
    for i in 0..n {
        let f = format!("f{i}").into_bytes();
        io.hset_mixed(b"h", &f, b"v").unwrap();
    }
    // 更新既有 field ×1000（混合路径：O(1)/次）
    let t0 = Instant::now();
    for i in 0..1000 {
        let f = format!("f{}", i * 31 % n).into_bytes();
        io.hset_mixed(b"h", &f, b"NEW").unwrap();
    }
    let mixed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    // 旧路径对照：整读整写 ×1000（O(N)/次）
    let t1 = Instant::now();
    for i in 0..1000 {
        let mut map = io.hash_load(b"h");
        let idx = i * 31 % n;
        if let Some(slot) = map.iter_mut().find(|(f, _)| f == &format!("f{idx}").into_bytes()) {
            slot.1 = b"OLD".to_vec();
        }
        io.hash_store(b"h", &map).unwrap();
    }
    let legacy_ms = t1.elapsed().as_secs_f64() * 1000.0;
    (mixed_ms, legacy_ms)
}

fn bench_zadd_update(n: usize) -> (f64, f64) {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };
    for i in 0..n {
        let m = format!("m{i}").into_bytes();
        io.zadd_mixed(b"z", i as f64, &m).unwrap();
    }
    let t0 = Instant::now();
    for i in 0..1000 {
        let m = format!("m{}", i * 31 % n).into_bytes();
        io.zadd_mixed(b"z", 1.5, &m).unwrap();
    }
    let mixed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    let t1 = Instant::now();
    for i in 0..1000 {
        let mut items = io.zset_load(b"z");
        let idx = i * 31 % n;
        if let Some(slot) = items.iter_mut().find(|(_, m)| m == &format!("m{idx}").into_bytes()) {
            slot.0 = 2.5;
        }
        io.zset_store(b"z", &items).unwrap();
    }
    let legacy_ms = t1.elapsed().as_secs_f64() * 1000.0;
    (mixed_ms, legacy_ms)
}

fn main() {
    for n in [100usize, 1000, 5000, 10000] {
        let (mx, lg) = bench_hset_update(n);
        println!("RESULT hset_update n={n} mixed={mx:.1}ms legacy={lg:.1}ms speedup={:.1}x", lg / mx);
    }
    for n in [100usize, 1000, 5000, 10000] {
        let (mx, lg) = bench_zadd_update(n);
        println!("RESULT zadd_update n={n} mixed={mx:.1}ms legacy={lg:.1}ms speedup={:.1}x", lg / mx);
    }
    // plan56 W0：枚举轴基线（N 含 4096 阈值初值点，供 G1 校准）
    for n in [1000usize, 4096, 10000, 100000] {
        bench_enum_axis(n);
    }
}

/// 自适应计时：先 1 次估时，再重复到目标时长，返回 (次数, ms/op)。
fn time_reps<F: FnMut()>(mut f: F, target_ms: f64) -> (usize, f64) {
    let t0 = Instant::now();
    f();
    let est = t0.elapsed().as_secs_f64() * 1000.0;
    let reps = ((target_ms / est.max(0.001)) as usize).clamp(0, 2000);
    let mut done = 1usize;
    let total_s = est;
    if reps > 0 {
        let t1 = Instant::now();
        for _ in 0..reps {
            f();
        }
        done += reps;
        let extra = t1.elapsed().as_secs_f64() * 1000.0;
        return (done, (total_s + extra) / done as f64);
    }
    (done, total_s)
}

/// plan56 W0 枚举轴基线：N 成员 zset 的枚举/范围读实测。
/// 口径说明：
/// - 干净态 = 预灌后无点更新，计数器新鲜度位=0，zset_load_view 走注册表
///   零点查快路径（29-🟠-10）；这是"写后读各键独立"的健康负载形态。
/// - 脏态 = 每次枚举前一次点更新（zadd_mixed 置脏位），zset_load_view
///   恒走合并读（N 次 member key 点查）——bench 混跑对拍塌方形态
///   （"持续热更新 + 高频枚举同键"，ZRANGE 0.06x 的正主），plan56 PAX 化靶点。
/// - 窄窗口 LIMIT 10 的 filter/skip/take 按 commands_ext::cmd_zrangebyscore
///   语义复刻（score_in_range + skip + take；RESP 编码不计，网络面对拍臂口径）。
fn bench_enum_axis(n: usize) {
    let engine = PksEngine::open_ephemeral().unwrap();
    engine.create_namespace("t").unwrap();
    let io = StructureIo { engine: &engine, ns: "t" };
    let key = b"z";
    for i in 0..n {
        let m = format!("m{i}").into_bytes();
        io.zadd_mixed(key, i as f64, &m).unwrap();
    }
    let score_in_range = |s: f64, min: f64, max: f64| s >= min && s <= max;

    // ① ZRANGE 0 -1 全枚举（干净态）——zset_load_view 全量 + 排序
    let (reps1, ms1) = time_reps(
        || {
            let v = io.zset_load_view(key);
            assert_eq!(v.len(), n);
        },
        1500.0,
    );
    println!("RESULT enum_axis n={n} op=zrange_full clean_ms_per_op={ms1:.3} reps={reps1}");

    // ② ZRANGEBYSCORE 窄窗口 LIMIT 10（干净态）：score 中段 10 个成员
    let mid = (n / 2) as f64;
    let (reps2, ms2) = time_reps(
        || {
            let v: Vec<(f64, Vec<u8>)> = io
                .zset_load_view(key)
                .into_iter()
                .filter(|(s, _)| score_in_range(*s, mid, mid + 9.0))
                .skip(0)
                .take(10)
                .collect();
            assert_eq!(v.len(), 10);
        },
        1500.0,
    );
    println!("RESULT enum_axis n={n} op=zrangebyscore_limit10 clean_ms_per_op={ms2:.3} reps={reps2}");

    // ③ ZCOUNT 半开窗口计数（干净态）：[n/4, 3n/4) 恰 n/2 个成员
    let lo = (n / 4) as f64;
    let (reps3, ms3) = time_reps(
        || {
            let cnt = io
                .zset_load_view(key)
                .iter()
                .filter(|(s, _)| *s >= lo && *s < 3.0 * lo)
                .count();
            assert_eq!(cnt, n / 2);
        },
        1500.0,
    );
    println!("RESULT enum_axis n={n} op=zcount_window clean_ms_per_op={ms3:.3} reps={reps3}");

    // ④ 脏态窄窗口 LIMIT 10：每次枚举前置一次点更新（置脏 → 合并读税）
    let m_upd = format!("m{}", n / 3).into_bytes();
    let (reps4, ms4) = time_reps(
        || {
            io.zadd_mixed(key, 1.5, &m_upd).unwrap();
            let v: Vec<(f64, Vec<u8>)> = io
                .zset_load_view(key)
                .into_iter()
                .filter(|(s, _)| score_in_range(*s, mid, mid + 9.0))
                .take(10)
                .collect();
            assert_eq!(v.len(), 10);
        },
        1500.0,
    );
    println!(
        "RESULT enum_axis n={n} op=zrangebyscore_limit10_dirty dirty_ms_per_op={ms4:.3} reps={reps4} dirty_ratio={:.1}x",
        ms4 / ms2.max(0.000001)
    );

    // ⑤ 脏态整写收敛价（参照）：读改写 zset_store 一次（枚举脏态的收敛时机）
    let t0 = Instant::now();
    let mut items = io.zset_load(key);
    if let Some(slot) = items.iter_mut().find(|(_, m)| m == &m_upd) {
        slot.0 = 2.5;
    }
    io.zset_store(key, &items).unwrap();
    let converge_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("RESULT enum_axis n={n} op=dirty_converge_fullwrite converge_ms={converge_ms:.3}");
}
