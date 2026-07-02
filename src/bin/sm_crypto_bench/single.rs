use pks_db::crypto::ec::{EcPoint, Sm9Curve};
use pks_db::crypto::field::Fp;
use pks_db::crypto::sm2::{Sm2KeyPair, Sm2Signature, sm2_decrypt, sm2_encrypt};
use pks_db::crypto::sm3::Sm3Hash;
use pks_db::crypto::sm4::Sm4Cipher;
use pks_db::crypto::sm9::{Sm9MasterKey, Sm9Session, Sm9Signature, sm9_pairing, sm9_unwrap};
use std::time::Instant;

use super::utils::{bench_single, write_single_stats};

// ══════════════════════════════════════════════════════════════════
// PART 1: SM2 single-op
// ══════════════════════════════════════════════════════════════════

pub fn bench_sm2_single(iters: u32, f: &mut std::fs::File) {
    bench_single("SM2-密钥生成", iters, f, || Sm2KeyPair::generate().ok());

    let kp = Sm2KeyPair::generate().expect("keygen");
    let msg_short = b"hello sm2";
    let msg_256 = &[0xABu8; 256];

    bench_single("SM2-签名(32B)", iters, f, || {
        Sm2Signature::sign(&kp, msg_short).ok()
    });

    bench_single("SM2-签名(256B)", iters, f, || {
        Sm2Signature::sign(&kp, msg_256).ok()
    });

    let sig = Sm2Signature::sign(&kp, msg_short).expect("sign");

    bench_single("SM2-验签", iters, f, || {
        Sm2Signature::verify(&kp.public_key, msg_short, &sig);
        Some(true)
    });

    bench_single("SM2-加密(32B)", iters, f, || {
        sm2_encrypt(&kp.public_key, msg_short).ok()
    });

    let ct = sm2_encrypt(&kp.public_key, msg_short).expect("encrypt");
    bench_single("SM2-解密", iters, f, || sm2_decrypt(&kp, &ct).ok());
}

// ══════════════════════════════════════════════════════════════════
// PART 1: SM3 single-op
// ══════════════════════════════════════════════════════════════════

pub fn bench_sm3_single(iters: u32, f: &mut std::fs::File) {
    let data_16 = vec![0xAAu8; 16];
    let data_1k = vec![0xAAu8; 1024];
    let data_1m = vec![0xAAu8; 1048576];

    bench_single("SM3-哈希(16B)", iters, f, || Sm3Hash::hash(&data_16));
    bench_single("SM3-哈希(1KB)", iters, f, || Sm3Hash::hash(&data_1k));

    // 1MB fewer iterations
    let n_mb = (iters / 10).max(5);
    let mut durs = Vec::new();
    for _ in 0..n_mb {
        let t0 = Instant::now();
        let _ = Sm3Hash::hash(&data_1m);
        durs.push(t0.elapsed());
    }
    write_single_stats(f, "SM3-哈希(1MB)", &durs);
}

// ══════════════════════════════════════════════════════════════════
// PART 1: SM4 single-op
// ══════════════════════════════════════════════════════════════════

pub fn bench_sm4_single(iters: u32, f: &mut std::fs::File) {
    let key = [0x01u8; 16];
    let cipher = Sm4Cipher::new(&key);
    let plain = [0xAAu8; 16];

    bench_single("SM4-块加密", iters, f, || cipher.encrypt_block(&plain));
    let ct_block = cipher.encrypt_block(&plain);
    bench_single("SM4-块解密", iters, f, || {
        cipher.decrypt_block(&ct_block)
    });

    // CBC per-op
    let iv = [0x02u8; 16];
    bench_single("SM4-CBC加密(1KB)", iters, f, || {
        cipher.encrypt_cbc(&iv, &[0xAAu8; 1024])
    });

    let cbc_ct = cipher.encrypt_cbc(&iv, &[0xAAu8; 1024]);
    bench_single("SM4-CBC解密(1KB)", iters, f, || {
        cipher.decrypt_cbc(&iv, &cbc_ct)
    });

    // GCM per-op
    let aad = b"sm4-gcm";
    bench_single("SM4-GCM加密(256B)", iters, f, || {
        cipher.encrypt_with_random_nonce(&[0xAAu8; 256], aad).ok()
    });
    let gcm_ct = cipher
        .encrypt_with_random_nonce(&[0xAAu8; 256], aad)
        .expect("gcm");
    bench_single("SM4-GCM解密(256B)", iters, f, || {
        cipher.decrypt_with_random_nonce(&gcm_ct, aad)
    });
}

// ══════════════════════════════════════════════════════════════════
// PART 1: SM9 single-op
// ══════════════════════════════════════════════════════════════════

pub fn bench_sm9_single(iters: u32, f: &mut std::fs::File) {
    let sm9_iters = (iters / 10).max(5);

    bench_single("SM9-主密钥生成", sm9_iters, f, || {
        Sm9MasterKey::generate().ok()
    });

    let master = Sm9MasterKey::generate().expect("master");
    let uid = b"bench@sm9.test";
    let msg = b"SM9 performance benchmark message";

    bench_single("SM9-用户密钥派生", sm9_iters, f, || {
        master.generate_user_key(uid).ok()
    });

    let ukey = master.generate_user_key(uid).expect("user key");

    bench_single("SM9-签名", sm9_iters, f, || {
        Sm9Signature::sign(&ukey, msg).ok()
    });

    let sig = Sm9Signature::sign(&ukey, msg).expect("sign");

    bench_single("SM9-验签", sm9_iters, f, || {
        Some(Sm9Signature::verify(&master.master_public, uid, msg, &sig))
    });

    let mut session = Sm9Session::new(&master);
    bench_single("SM9-验签(Session)", sm9_iters, f, || {
        Some(session.verify(uid, msg, &sig))
    });

    let klen: usize = 32;
    bench_single("SM9-wrap", sm9_iters, f, || master.wrap_key(uid, klen).ok());

    let (_, enc) = master.wrap_key(uid, klen).expect("wrap");
    bench_single("SM9-unwrap", sm9_iters, f, || {
        sm9_unwrap(&master.master_public, &enc, klen, uid).ok()
    });

    let curve = Sm9Curve::params();
    let g1 = EcPoint::new(Fp::new(curve.gx, curve.p), Fp::new(curve.gy, curve.p));
    let g2 = pks_db::crypto::sm9::g2::g2_generator(&curve);
    bench_single("SM9-R-ate配对", sm9_iters, f, || {
        sm9_pairing(&g1, &g2, &curve);
        Some(true)
    });
}

// ══════════════════════════════════════════════════════════════════
