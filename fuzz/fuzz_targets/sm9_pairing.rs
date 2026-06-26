//! SM9 配对 Fuzz Harness
//!
//! 目标：100% 覆盖 SM9 配对核心路径
//! - `sm9_pairing()` - G1×G2 配对
//! - 双线性验证：e(aP, Q) = e(P, aQ)

#![no_main]
use libfuzzer_sys::fuzz_target;
use pks_db::crypto::sm9::{sm9_pairing, Sm9MasterKey, Sm9PrivateKey, Sm9PublicKey};
use pks_db::crypto::ec::{EcPoint, Sm9Curve};
use pks_db::crypto::big_int::U256;

fuzz_target!(|data: &[u8]| {
    if data.len() < 64 {
        return; // 至少需要派生 G1 点 + 标量
    }
    
    let curve = Sm9Curve::params();
    
    // 从 fuzz 输入派生 G1 点
    let gx = U256::from_bytes_be(&data[0..32]).unwrap_or(U256::ONE);
    let gy = U256::from_bytes_be(&data[32..64]).unwrap_or(U256::ONE);
    let p = EcPoint::new(gx, gy);
    
    // 派生标量 a
    let a = if data.len() >= 96 {
        U256::from_bytes_be(&data[64..96]).unwrap_or(U256::ONE)
    } else {
        U256::ONE
    };
    
    // G2 点 Ppub（使用标准密钥派生）
    let master = Sm9MasterKey::generate();
    let ppub = master.public_key();
    
    // 验证双线性：e(aP, Q) = e(P, aQ)
    if let Ok(ap) = p.mul_scalar(&a, &curve) {
        let left = sm9_pairing(&ap, &ppub, &curve);
        
        if let Ok(aq) = ppub.mul_scalar(&a, &curve) {
            let right = sm9_pairing(&p, &aq, &curve);
            assert_eq!(left, right, "双线性应成立: e(aP,Q) = e(P,aQ)");
        }
    }
});
