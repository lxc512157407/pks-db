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

# 验证签入的 fuzz/Cargo.toml 包含全部 10 个 target（不覆盖，只校验）
if [ -f "fuzz/Cargo.toml" ]; then
    target_count=$(grep -c '^\[\[bin\]\]' fuzz/Cargo.toml || true)
    echo "📋 fuzz/Cargo.toml 已存在，包含 ${target_count} 个 target（预期 10 个）"
    if [ "$target_count" -ne 10 ]; then
        echo "⚠️  警告：target 数量异常，请确认 fuzz/Cargo.toml 未丢失"
    fi
else
    echo "❌ 缺少 fuzz/Cargo.toml（签入版本应含 10 个 target）"
    exit 1
fi

echo "✅ 模糊测试环境校验完成！"
echo ""
echo "📝 可用目标（10 个）："
if [ -f "fuzz/Cargo.toml" ]; then
    grep -A1 '^\[\[bin\]\]' fuzz/Cargo.toml | grep 'name =' | sed 's/.*name = "\(.*\)".*/   - \1/' || true
fi
echo ""
echo "🚀 运行模糊测试："
echo "   cd fuzz && cargo fuzz run <target_name>"
echo "   # CI smoke-test 会跑全部 10 个 target × 1min"
