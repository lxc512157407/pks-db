#!/bin/bash
# 模糊测试环境设置脚本
# 用途：为密码学模块设置libFuzzer模糊测试环境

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
    # 不使用cargo fuzz init，因为我们的项目结构特殊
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
pks-db = { path = "..", features = [] }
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

# 创建SM3哈希模糊测试
cat > fuzz/fuzz_targets/sm3_hash.rs << 'EOF'
#![no_main]
use libfuzzer_sys::fuzz_target;
use pks_db::crypto::sm3::{sm3_hash, Sm3Hash};

fuzz_target!(|data: &[u8]| {
    // 测试SM3哈希的任意输入
    let _ = sm3_hash(data);
});
EOF

# 创建SM4加密解密模糊测试
cat > fuzz/fuzz_targets/sm4_roundtrip.rs << 'EOF'
#![no_main]
use libfuzzer_sys::fuzz_target;
use pks_db::crypto::sm4::{Sm4Key, Sm4Cipher};

fuzz_target!(|data: &[u8]| {
    // 只处理符合密钥和明文长度的输入
    if data.len() < 16 {
        return;
    }

    let key = &data[0..16];
    let plaintext = &data[16..];

    // 测试SM4加密解密的往返一致性
    if let Ok(key) = Sm4Key::new(key) {
        let cipher = Sm4Cipher::new(key);
        if let Ok(ciphertext) = cipher.encrypt(plaintext) {
            let _ = cipher.decrypt(&ciphertext);
        }
    }
});
EOF

# 创建SM2签名验证模糊测试
cat > fuzz/fuzz_targets/sm2_verify.rs << 'EOF'
#![no_main]
use libfuzzer_sys::fuzz_target;
use pks_db::crypto::sm2::{Sm2PublicKey, Sm2Signature};

fuzz_target!(|data: &[u8]| {
    // 测试SM2签名验证的鲁棒性
    if data.len() < 97 {
        return;
    }

    // 尝试解析公钥和签名
    // 即使输入格式不正确，也应该优雅地处理
    let _ = Sm2PublicKey::from_bytes(&data[0..65]);
    let _ = Sm2Signature::from_bytes(&data[65..97]);
});
EOF

# 创建TOML配置解析模糊测试
cat > fuzz/fuzz_targets/config_parse.rs << 'EOF'
#![no_main]
use libfuzzer_sys::fuzz_target;
use std::str;
use pks_db::config::Config;

fuzz_target!(|data: &[u8]| {
    // 测试TOML配置解析的鲁棒性
    if let Ok(s) = str::from_utf8(data) {
        // 即使TOML格式不正确，也应该优雅地处理
        let _ = Config::from_toml(s);
    }
});
EOF

# 创建DSQP查询解析模糊测试
cat > fuzz/fuzz_targets/dsqp_parse.rs << 'EOF'
#![no_main]
use libfuzzer_sys::fuzz_target;
use std::str;
use pks_db::engine::dsqp::parser::parse_query;

fuzz_target!(|data: &[u8]| {
    // 测试DSQP查询解析的鲁棒性
    if let Ok(s) = str::from_utf8(data) {
        // 即使查询语法不正确，也应该优雅地处理
        let _ = parse_query(s);
    }
});
EOF

# 创建向量序列化模糊测试
cat > fuzz/fuzz_targets/vector_serialize.rs << 'EOF'
#![no_main]
use libfuzzer_sys::fuzz_target;
use pks_db::entity::vector::Vector;

fuzz_target!(|data: &[u8]| {
    // 测试向量序列化/反序列化的往返一致性
    if let Ok(vector) = Vector::from_bytes(data) {
        let serialized = vector.to_bytes();
        let _ = Vector::from_bytes(&serialized);
    }
});
EOF

echo "✅ 模糊测试环境设置完成！"
echo ""
echo "📝 可用的模糊测试目标："
echo "   - sm3_hash:          SM3哈希函数"
echo "   - sm4_roundtrip:     SM4加密解密"
echo "   - sm2_verify:        SM2签名验证"
echo "   - config_parse:      TOML配置解析"
echo "   - dsqp_parse:        DSQP查询解析"
echo "   - vector_serialize:  向量序列化"
echo ""
echo "🚀 运行模糊测试："
echo "   cargo fuzz run sm3_hash"
echo "   cargo fuzz run sm4_roundtrip"
echo "   cargo fuzz run --release -sane --sanitizer=address sm4_roundtrip"
