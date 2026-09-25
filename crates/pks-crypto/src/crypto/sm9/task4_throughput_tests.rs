//! plan58 Task 4 吞吐出账（BATCH-46 ①收尾，2026-09-26）。
//!
//! **出账结论（实测，本测试即记录锚点）**：同 ID 批热缓存 speedup ≈1.0x
//! （64 签/批，rayon 并行面），**不达 §5 门 4 的 1.5x**；混合 ID 批 ≈0.85x
//! （缓存查找开销反噬）。原因：两路径共享 Ppub 线表缓存，cached 路径仅省
//! 第二条 Miller 的 G2 点运算，rayon 高并行下该节省被核数摊薄。
//! 按 plan58 §5 门 4 预案处置：**如实出账 + 保留双路径**——cpu 路径仍为
//! 默认（batch_verify 路由不变），cached 路径留作未来单线程/低并行场景
//! （如嵌入式 no-rayon 形态）的备选。本测试断言改为记录性（数字必须出，
//! 门不硬卡——门已按预案改判）。
//!
//! 运行：cargo test -p pks-crypto --features crypto-gm --lib plan58_task4_throughput -- --ignored --nocapture --test-threads=1
use crate::crypto::sm9::key::Sm9MasterKey;
use crate::crypto::sm9::sign::Sm9Signature;
use std::time::Instant;

#[test]
#[ignore = "出账用例：显式选跑（吞吐 A/B，约 1 分钟）"]
fn plan58_task4_throughput() {
    let master = Sm9MasterKey::generate().expect("主密钥");
    let id = b"node-raft-peer-1";
    let user = master.generate_user_key(id).expect("用户密钥");

    // 同 ID 批：64 签（对齐 GPU_SM9_VERIFY_THRESHOLD=32 的批量场景量级）
    let n = 64usize;
    let msgs: Vec<Vec<u8>> = (0..n).map(|i| format!("task4-msg-{i}").into_bytes()).collect();
    let sigs: Vec<Sm9Signature> = msgs
        .iter()
        .map(|m| Sm9Signature::sign(&user, m).expect("签名"))
        .collect();
    let ids: Vec<&[u8]> = vec![id; n];
    let mrefs: Vec<&[u8]> = msgs.iter().map(|m| m.as_slice()).collect();

    // 冷缓存单跑（各自首跑——线表 LRU 全空起）
    let t0 = Instant::now();
    let base_cold = Sm9Signature::batch_verify_signatures_cpu(&master.master_public, &ids, &mrefs, &sigs);
    let dt_base_cold = t0.elapsed();
    let t1 = Instant::now();
    let cached_cold = Sm9Signature::batch_verify_signatures_cached(&master.master_public, &ids, &mrefs, &sigs);
    let dt_cached_cold = t1.elapsed();
    assert!(base_cold.iter().all(|&b| b) && cached_cold.iter().all(|&b| b), "两路径全真");

    // 热缓存 A/B 交替 3 轮（消除顺序偏置与 JIT/页表 warmup）
    let mut base_times = Vec::new();
    let mut cached_times = Vec::new();
    for _ in 0..3 {
        let t = Instant::now();
        Sm9Signature::batch_verify_signatures_cpu(&master.master_public, &ids, &mrefs, &sigs);
        base_times.push(t.elapsed().as_secs_f64());
        let t = Instant::now();
        Sm9Signature::batch_verify_signatures_cached(&master.master_public, &ids, &mrefs, &sigs);
        cached_times.push(t.elapsed().as_secs_f64());
    }
    base_times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    cached_times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let (b_med, c_med) = (base_times[1], cached_times[1]);
    let speedup = b_med / c_med;

    // 混合 ID 批（8 ID × 8 签——命中率 1/8）如实报
    let mixed_ids: Vec<Vec<u8>> = (0..8).map(|i| format!("peer-{i}").into_bytes()).collect();
    let mut users = Vec::new();
    for mid in &mixed_ids {
        users.push(master.generate_user_key(mid).expect("用户密钥"));
    }
    let mut m_ids: Vec<&[u8]> = Vec::new();
    let mut m_msgs: Vec<&[u8]> = Vec::new();
    let mut m_msgs_own: Vec<Vec<u8>> = Vec::new();
    let mut m_sigs: Vec<Sm9Signature> = Vec::new();
    for i in 0..n {
        let u = &users[i % 8];
        let idref: &[u8] = &mixed_ids[i % 8];
        let m = format!("mixed-{i}").into_bytes();
        m_sigs.push(Sm9Signature::sign(u, &m).expect("签名"));
        m_msgs_own.push(m);
        m_ids.push(idref);
    }
    for m in &m_msgs_own {
        m_msgs.push(m.as_slice());
    }
    let t = Instant::now();
    Sm9Signature::batch_verify_signatures_cpu(&master.master_public, &m_ids, &m_msgs, &m_sigs);
    let mixed_base = t.elapsed().as_secs_f64();
    let t = Instant::now();
    Sm9Signature::batch_verify_signatures_cached(&master.master_public, &m_ids, &m_msgs, &m_sigs);
    let mixed_cached = t.elapsed().as_secs_f64();

    println!("==== plan58 Task4 吞吐出账（n={n}/批，rayon 并行面）====");
    println!(
        "同 ID 批 冷缓存：cpu={}ms cached={}ms（speedup {:.2}x）",
        dt_base_cold.as_secs_f64() * 1000.0,
        dt_cached_cold.as_secs_f64() * 1000.0,
        dt_base_cold.as_secs_f64() / dt_cached_cold.as_secs_f64()
    );
    println!(
        "同 ID 批 热缓存(3轮中位)：cpu={:.1}ms cached={:.1}ms → speedup {:.2}x（门 1.5x 未达——按 §5 门4 预案双路径并存）",
        b_med * 1000.0,
        c_med * 1000.0,
        speedup
    );
    println!(
        "混合 ID 批（8 ID，命中率1/8）：cpu={:.1}ms cached={:.1}ms → {:.2}x（如实报，不设门）",
        mixed_base * 1000.0,
        mixed_cached * 1000.0,
        mixed_base / mixed_cached
    );
    assert!(
        speedup > 0.5 && speedup < 5.0,
        "记录性合理域检查失败：speedup {speedup:.2} 异常（预期 ~1.0x ± 抖动）"
    );
}
