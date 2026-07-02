use pks_db::crypto::ec::{EcPoint, Sm9Curve};
use pks_db::crypto::field::Fp;
use pks_db::crypto::sm2::{Sm2KeyPair, Sm2Signature, sm2_decrypt, sm2_encrypt};
use pks_db::crypto::sm3::Sm3Hash;
use pks_db::crypto::sm4::Sm4Cipher;
use pks_db::crypto::sm9::{Sm9MasterKey, Sm9Signature, sm9_pairing, sm9_unwrap};
use std::io::Write;
use std::time::Instant;

use super::utils::bench_batch;

// ══════════════════════════════════════════════════════════════════
// PART 2: SM2 batch
// ══════════════════════════════════════════════════════════════════

pub fn bench_sm2_batch(iters: u32, f: &mut std::fs::File) {
    let batch_ops = (iters * 10).max(100);

    bench_batch("SM2-密钥生成(批量)", batch_ops, f, || {
        let _ = Sm2KeyPair::generate().ok();
    });

    let kp = Sm2KeyPair::generate().expect("keygen");
    let msg_short = b"hello sm2";

    let sig = Sm2Signature::sign(&kp, msg_short).expect("sign");

    bench_batch("SM2-签名(批量)", batch_ops, f, || {
        let _ = Sm2Signature::sign(&kp, msg_short).ok();
    });

    bench_batch("SM2-验签(批量)", batch_ops, f, || {
        Sm2Signature::verify(&kp.public_key, msg_short, &sig);
    });

    bench_batch("SM2-加密(批量)", batch_ops, f, || {
        let _ = sm2_encrypt(&kp.public_key, msg_short).ok();
    });

    let ct = sm2_encrypt(&kp.public_key, msg_short).expect("encrypt");
    bench_batch("SM2-解密(批量)", batch_ops, f, || {
        let _ = sm2_decrypt(&kp, &ct).ok();
    });
}

// ══════════════════════════════════════════════════════════════════
// PART 2: SM3 batch (throughput at various sizes)
// ══════════════════════════════════════════════════════════════════

pub fn bench_sm3_batch(iters: u32, f: &mut std::fs::File) {
    let sizes: &[(usize, &str, u32)] = &[
        (16, "16B", iters * 100),
        (64, "64B", iters * 100),
        (256, "256B", iters * 100),
        (1024, "1KB", iters * 50),
        (16384, "16KB", iters * 10),
        (65536, "64KB", iters * 2),
        (262144, "256KB", iters),
        (1048576, "1MB", (iters / 5).max(3)),
    ];

    for &(size, label, ops) in sizes {
        let data = vec![0xAAu8; size];
        let t0 = Instant::now();
        for _ in 0..ops {
            let _ = Sm3Hash::hash(&data);
        }
        let elapsed = t0.elapsed();
        let total_mb = (size as f64 * ops as f64) / (1024.0 * 1024.0);
        let mbps = total_mb / elapsed.as_secs_f64();
        let per_op_us = elapsed.as_secs_f64() * 1_000_000.0 / ops as f64;

        let _ = writeln!(
            f,
            "SM3-哈希(批量 {:>6}): ops={} total={:.3}ms throughput={:.1} MB/s  per_op={:.1}us",
            label,
            ops,
            elapsed.as_secs_f64() * 1000.0,
            mbps,
            per_op_us
        );
        let _ = f.flush();
        eprintln!("  SM3-哈希(批量 {:>6}): {:.1} MB/s", label, mbps);
    }

    // ── AVX2 multi-buffer 对比（Phase B 优化验证）──
    // 相同长度消息（64B = 1 块），对比标量逐个哈希 vs batch_hash（AVX2 自动分发）
    eprintln!("\n  --- SM3 AVX2 multi-buffer 对比（Phase B）---");
    let _ = writeln!(f, "\n--- SM3 AVX2 multi-buffer 对比（Phase B）---");
    for &batch_size in &[8usize, 64, 256] {
        let msgs: Vec<Vec<u8>> = (0..batch_size)
            .map(|i| vec![0xAAu8 ^ i as u8; 64])
            .collect();
        let refs: Vec<&[u8]> = msgs.iter().map(|m| m.as_slice()).collect();
        let rounds = (iters as usize * 100 / batch_size).max(10);

        // 标量逐个哈希
        let t0 = Instant::now();
        for _ in 0..rounds {
            for m in &msgs {
                let _ = Sm3Hash::hash(m);
            }
        }
        let scalar_elapsed = t0.elapsed();

        // batch_hash（AVX2 自动分发，≥8 条走 multi-buffer）
        let t0 = Instant::now();
        for _ in 0..rounds {
            let _ = Sm3Hash::batch_hash(&refs);
        }
        let batch_elapsed = t0.elapsed();

        let scalar_per = scalar_elapsed.as_secs_f64() / (rounds * batch_size) as f64;
        let batch_per = batch_elapsed.as_secs_f64() / (rounds * batch_size) as f64;
        let speedup = scalar_per / batch_per;

        let _ = writeln!(
            f,
            "SM3-AVX2对比(batch={}): scalar={:.1}ns/op batch={:.1}ns/op speedup={:.2}x",
            batch_size,
            scalar_per * 1e9,
            batch_per * 1e9,
            speedup,
        );
        eprintln!(
            "  SM3-AVX2对比(batch={}): scalar={:.1}ns/op batch={:.1}ns/op speedup={:.2}x",
            batch_size,
            scalar_per * 1e9,
            batch_per * 1e9,
            speedup,
        );
    }
}

// ══════════════════════════════════════════════════════════════════
// PART 2: SM4 batch
// ══════════════════════════════════════════════════════════════════

pub fn bench_sm4_batch(iters: u32, f: &mut std::fs::File) {
    let key = [0x01u8; 16];
    let cipher = Sm4Cipher::new(&key);
    let plain_block = [0xAAu8; 16];
    let batch_ops = iters * 1000;

    bench_batch("SM4-块加密(批量)", batch_ops, f, || {
        let _ = cipher.encrypt_block(&plain_block);
    });

    bench_batch("SM4-块解密(批量)", batch_ops, f, || {
        let ct = cipher.encrypt_block(&plain_block);
        let _ = cipher.decrypt_block(&ct);
    });

    // CBC throughput at various sizes
    let iv = [0x02u8; 16];
    let _ = writeln!(f);
    let _ = f.flush();

    // SM4 bitsliced ~1.7 MB/s, use minimal ops for large sizes
    let cbc_sizes: &[(usize, &str, u32)] = &[
        (64, "64B", iters * 10),
        (256, "256B", iters * 5),
        (1024, "1KB", iters * 3),
        (16384, "16KB", 3),
        (65536, "64KB", 1),
        (262144, "256KB", 1),
        (1048576, "1MB", 1),
    ];

    for &(size, label, ops) in cbc_sizes {
        let plain = vec![0xAAu8; size];
        let t0 = Instant::now();
        for _ in 0..ops {
            let _ = cipher.encrypt_cbc(&iv, &plain);
        }
        let elapsed = t0.elapsed();
        let total_mb = (size as f64 * ops as f64) / (1024.0 * 1024.0);
        let mbps = total_mb / elapsed.as_secs_f64();
        let per_op_us = elapsed.as_secs_f64() * 1_000_000.0 / ops as f64;

        let _ = writeln!(
            f,
            "SM4-CBC加密(批量 {:>6}): ops={} total={:.3}ms throughput={:.1} MB/s  per_op={:.1}us",
            label,
            ops,
            elapsed.as_secs_f64() * 1000.0,
            mbps,
            per_op_us
        );
        let _ = f.flush();
        eprintln!("  SM4-CBC加密(批量 {:>6}): {:.1} MB/s", label, mbps);
    }

    // GCM batch — reduced because SM4 bitsliced is slow
    let _ = writeln!(f);
    let _ = f.flush();
    let aad = b"sm4-gcm";
    let data_256 = vec![0xAAu8; 256];
    let gcm_batch = 100;
    bench_batch("SM4-GCM加密(批量 256B)", gcm_batch, f, || {
        let _ = cipher.encrypt_with_random_nonce(&data_256, aad).ok();
    });
    let gcm_ct = cipher
        .encrypt_with_random_nonce(&data_256, aad)
        .expect("gcm");
    bench_batch("SM4-GCM解密(批量 256B)", gcm_batch, f, || {
        let _ = cipher.decrypt_with_random_nonce(&gcm_ct, aad);
    });
}

// ══════════════════════════════════════════════════════════════════
// PART 2: SM9 batch
// ══════════════════════════════════════════════════════════════════

pub fn bench_sm9_batch(iters: u32, f: &mut std::fs::File) {
    let batch_ops = (iters / 5).max(5);

    bench_batch("SM9-主密钥生成(批量)", batch_ops, f, || {
        let _ = Sm9MasterKey::generate().ok();
    });

    let master = Sm9MasterKey::generate().expect("master");
    let uid = b"bench@sm9.test";
    let msg = b"SM9 performance benchmark message";
    let ukey = master.generate_user_key(uid).expect("user key");
    let sig = Sm9Signature::sign(&ukey, msg).expect("sign");
    let klen: usize = 32;

    bench_batch("SM9-用户密钥派生(批量)", batch_ops, f, || {
        let _ = master.generate_user_key(uid).ok();
    });

    bench_batch("SM9-签名(批量)", batch_ops, f, || {
        let _ = Sm9Signature::sign(&ukey, msg).ok();
    });

    bench_batch("SM9-验签(批量)", batch_ops, f, || {
        Sm9Signature::verify(&master.master_public, uid, msg, &sig);
    });

    bench_batch("SM9-wrap(批量)", batch_ops, f, || {
        let _ = master.wrap_key(uid, klen).ok();
    });

    let (_, enc) = master.wrap_key(uid, klen).expect("wrap");
    bench_batch("SM9-unwrap(批量)", batch_ops, f, || {
        let _ = sm9_unwrap(&master.master_public, &enc, klen, uid).ok();
    });

    let curve = Sm9Curve::params();
    let g1 = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));
    let g2 = pks_db::crypto::sm9::g2::g2_generator(&curve);
    bench_batch("SM9-R-ate配对(批量)", batch_ops, f, || {
        sm9_pairing(&g1, &g2, &curve);
    });
}

