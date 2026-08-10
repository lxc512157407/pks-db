#!/bin/bash
# 模糊测试环境设置脚本
# 用途：为密码学模块设置 libFuzzer 模糊测试环境
#
# 修复记录（2026-08-10）：
# - features = [] → features = ["crypto-gm"]（sm3/sm4/sm2 均在 crypto-gm feature 门控下）
# - sm3: sm3_hash(data) → Sm3Hash::hash(data)（无独立 sm3_hash 函数）
# - sm4: Sm4Key::new/Sm4Cipher::new/encrypt → Sm4Cipher::new(&[u8;16])/batch_encrypt_blocks
# - sm2: Sm2PublicKey::from_bytes → Sm2Signature::from_bytes(&[u8;64])（无 Sm2PublicKey 类型）
# - config_parse: 移除（PksConfig 无 from_toml 公开 API，仅 load(path)）
# - dsqp_parse / vector_serialize: 移除（对应模块路径不存在）

set -e

echo "🔥 设置PKS-DB模糊测试环境..."

# 检查是否安装了cargo-fuzz
if ! command -v cargo-fuzz &> /dev/null; then
    echo "📦 安装cargo-fuzz..."
    cargo install cargo-fuzz --no-default-features
else
    echo "✅ cargo-fuzz已安装"
fi

# 初始化模糊测试目录（如果不存在）
if [ ! -d "fuzz" ]; then
    echo "📁 初始化模糊测试目录..."
    mkdir -p fuzz/fuzz_targets
fi

# 创建模糊测试配置
cat > fuzz/Cargo.toml << 'EOF'
[package]
name = "pks-db-fuzz"
version = "0.0.0"
publish = false
edition = "2021"

[dependencies]
pks-db = { path = "..", features = ["crypto-gm"] }
libfuzzer-sys = "0.4"

# 防止模糊测试在常规测试中运行
[profile.release]
opt-level = 3
debug = true
rpath = false
lto = true
debug-assertions = false
codegen-units = 1
panic = "abort"

[profile.dev]
opt-level = 0
EOF

# ── SM3 哈希模糊测试 ──
# API: Sm3Hash::hash(&[u8]) -> [u8; 32]
cat > fuzz/fuzz_targets/sm3_hash.rs << 'EOF'
#![no_main]
use libfuzzer_sys::fuzz_target;
use pks_db::crypto::sm3::Sm3Hash;

fuzz_target!(|data: &[u8]| {
    // SM3 对任意长度输入应产生 32 字节摘要，绝不 panic
    let _ = Sm3Hash::hash(data);
});
EOF

# ── SM4 加密解密往返模糊测试 ──
# API: Sm4Cipher::new(&[u8; 16]) -> Self
#      batch_encrypt_blocks(&[u8]) -> Vec<u8>（按 16 字节分块加密）
#      batch_decrypt_blocks(&[u8]) -> Vec<u8>
cat > fuzz/fuzz_targets/sm4_roundtrip.rs << 'EOF'
#![no_main]
use libfuzzer_sys::fuzz_target;
use pks_db::crypto::sm4::Sm4Cipher;

fuzz_target!(|data: &[u8]| {
    // 至少需要 16 字节作为密钥，且明文须为 16 字节倍数
    if data.len() < 32 {
        return;
    }

    let key_bytes: &[u8; 16] = data[0..16].try_into().unwrap();
    let plaintext = &data[16..];
    // batch_encrypt_blocks 要求明文长度是 16 的倍数
    if plaintext.len() % 16 != 0 {
        return;
    }

    let cipher = Sm4Cipher::new(key_bytes);
    let ciphertext = cipher.batch_encrypt_blocks(plaintext);
    let decrypted = cipher.batch_decrypt_blocks(&ciphertext);
    // 往返一致性：解密结果必须等于明文
    assert_eq!(decrypted.as_slice(), plaintext, "SM4 roundtrip mismatch");
});
EOF

# ── SM2 签名反序列化鲁棒性模糊测试 ──
# API: Sm2Signature::from_bytes(&[u8; 64]) -> PksResult<Self>
cat > fuzz/fuzz_targets/sm2_verify.rs << 'EOF'
#![no_main]
use libfuzzer_sys::fuzz_target;
use pks_db::crypto::sm2::Sm2Signature;

fuzz_target!(|data: &[u8]| {
    // Sm2Signature::from_bytes 需要恰好 64 字节
    if data.len() < 64 {
        return;
    }

    let sig_bytes: &[u8; 64] = data[0..64].try_into().unwrap();
    // 任意 64 字节输入：合法签名返回 Ok，非法返回 Err，绝不 panic
    let _ = Sm2Signature::from_bytes(sig_bytes);
});
EOF

echo "✅ 模糊测试环境设置完成！"
echo ""
echo "📝 可用的模糊测试目标（3 个，均需 crypto-gm feature）："
echo "   - sm3_hash:       SM3 哈希任意输入不 panic"
echo "   - sm4_roundtrip:  SM4 加密→解密往返一致性"
echo "   - sm2_verify:     SM2 签名反序列化鲁棒性"
echo ""
echo "🚀 运行模糊测试："
echo "   cargo fuzz run sm3_hash"
echo "   cargo fuzz run sm4_roundtrip"
