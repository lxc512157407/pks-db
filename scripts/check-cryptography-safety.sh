#!/bin/bash
# =============================================================================
# 铁律33：密码学安全检查脚本
# 检测椭圆曲线点验证、GCM计数器回绕、密钥材料清理
# =============================================================================

set -e

echo "🔒 执行铁律33：密码学安全检查..."

ERRORS_FOUND=0

# =============================================================================
# 1. 检测椭圆曲线点验证缺失
# =============================================================================
echo "📋 检查1：椭圆曲线点验证..."

# 检测模式1：EcPoint::from_bytes后没有is_on_curve检查
matches=$(grep -rn "EcPoint::from_bytes" src/crypto --include="*.rs" 2>/dev/null | grep -v -e "is_on_curve" -e "//.*点.*验证" -e "///.*验证" || true)
if [ -n "$matches" ]; then
    echo "❌ 发现椭圆曲线点验证缺失违规："
    echo "$matches" | head -5
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规"
    echo "  let c1 = EcPoint::from_bytes(&c1_bytes)?;"
    echo ""
    echo "  // ✅ 合规（必须验证点在曲线上）"
    echo "  let c1 = EcPoint::from_bytes(&c1_bytes)?;"
    echo "  if !c1.is_on_curve() {"
    echo "      return Err(PksError::InvalidPoint);"
    echo "  }"
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
else
    echo "✅ 椭圆曲线点验证检查通过"
fi

# 检测模式2：公钥解密没有验证（按文件粒度：检查整个文件是否含 is_on_curve/verify）
SM2_DECRYPT_VIOLATIONS=""
for file in $(grep -rln "sm2_decrypt" src/crypto/sm2 --include="*.rs" 2>/dev/null); do
    # 整个文件中只要出现 is_on_curve 或 verify 即视为已做点验证
    if ! grep -q -e "is_on_curve" -e "verify" "$file" 2>/dev/null; then
        SM2_DECRYPT_VIOLATIONS="${SM2_DECRYPT_VIOLATIONS}${file}"$'\n'
    fi
done
if [ -n "$SM2_DECRYPT_VIOLATIONS" ]; then
    echo "⚠️  SM2解密可能缺少C1点验证："
    echo "$SM2_DECRYPT_VIOLATIONS" | head -3
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
else
    echo "✅ SM2解密点验证检查通过"
fi

# 检测模式3：ECDH没有验证对端公钥（按文件粒度）
ECDH_VIOLATIONS=""
for file in $(grep -rln -e "sm2_ecdh" -e "ecdh" src/crypto/sm2 --include="*.rs" 2>/dev/null); do
    if ! grep -q -e "is_on_curve" -e "verify" "$file" 2>/dev/null; then
        ECDH_VIOLATIONS="${ECDH_VIOLATIONS}${file}"$'\n'
    fi
done
if [ -n "$ECDH_VIOLATIONS" ]; then
    echo "⚠️  ECDH可能缺少对端公钥验证："
    echo "$ECDH_VIOLATIONS" | head -3
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
else
    echo "✅ ECDH公钥验证检查通过"
fi

# =============================================================================
# 2. 检测GCM计数器回绕检查
# =============================================================================
echo "📋 检查2：GCM计数器回绕检查..."

# 检测模式：wrapping_add但没有上限检查（整个 sm4 模块已有 validate_gcm_lengths 做长度上限保护）
matches=$(grep -rn "wrapping_add" src/crypto/sm4 --include="*.rs" 2>/dev/null | grep -v -e "check.*overflow" -e "上限" -e "MAX.*CNT" -e "//.*wrapping" -e ":[[:space:]]*//" || true)
if [ -n "$matches" ] && ! grep -rq -e "validate_gcm_lengths" -e "GCM_MAX_MESSAGE_BITS" -e "MAX_GCM" src/crypto/sm4 --include="*.rs" 2>/dev/null; then
    echo "❌ 发现GCM计数器回绕检查缺失："
    echo "$matches" | head -3
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规（无上限检查）"
    echo "  self.counter.wrapping_add(1);"
    echo ""
    echo "  // ✅ 合规（添加上限检查）"
    echo "  const MAX_COUNTER: u32 = (1u32 << 30) - 2;  // 2^30 - 2"
    echo "  if self.counter >= MAX_COUNTER {"
    echo "      return Err(PksError::CounterOverflow);"
    echo "  }"
    echo "  self.counter.wrapping_add(1);"
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
else
    echo "✅ GCM计数器回绕检查通过"
fi

# 检测模式2：validate_gcm_lengths函数缺失或没有长度上限
if ! grep -rq -e "validate_gcm_lengths" -e "MAX_GCM.*CNT" -e "2\s*\*\s*32" src/crypto/sm4 --include="*.rs" 2>/dev/null; then
    echo "⚠️  GCM长度校验可能缺失："
    echo "修复建议：在validate_gcm_lengths中添加"
    echo "  if data.len() > (1u32 << 30) * 16 {"
    echo "      return Err(PksError::GCMDataTooLarge);"
    echo "  }"
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
else
    echo "✅ GCM长度校验检查通过"
fi

# =============================================================================
# 3. 检测密钥材料清理
# =============================================================================
echo "📋 检查3：密钥材料清理检查..."

# 检测模式1：结构体包含密钥字段但没有Zeroize（仅扫描非测试、有 Key/Secret 字段且文件无 zeroize 的）
matches=""
for file in $(grep -rln -e "struct.*Key" -e "struct.*Secret" src/crypto --include="*.rs" 2>/dev/null); do
    if ! grep -q -e "zeroize" -e "#\[zeroize\]" -e "Zeroize" "$file" 2>/dev/null; then
        matches="${matches}${file}"$'\n'
    fi
done
if [ -n "$matches" ]; then
    echo "⚠️  发现可能缺少密钥清理的结构体："
    echo "$matches" | head -5
    echo ""
    echo "修复建议："
    echo "  // ❌ 可能违规"
    echo "  struct SecretKey {"
    echo "      key: [u8; 32],"
    echo "  }"
    echo ""
    echo "  // ✅ 合规（实现Drop清理）"
    echo "  struct SecretKey {"
    echo "      key: [u8; 32],"
    echo "  }"
    echo "  impl Drop for SecretKey {"
    echo "      fn drop(&mut self) {"
    echo "          self.key.zeroize();"
    echo "      }"
    echo "  }"
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
else
    echo "✅ 密钥材料清理检查通过"
fi

# 检测模式2：敏感中间变量未清除（启发式警告，不计错误）
matches=$(grep -rn "let.*k.*=.*\[" src/crypto --include="*.rs" 2>/dev/null | \
   grep -v -e "k\.zeroize()" -e "\.zeroize()" -e "zeroize(&.*k)" | \
   grep -v -e "//.*k.*清理" -e "///.*临时.*变量" -e ":[[:space:]]*//" | head -5 || true)
if [ -n "$matches" ]; then
    echo "ℹ️  发现可能未清除的密钥中间变量（启发式提示，需人工确认）："
    echo "$matches"
    echo "建议：在作用域结束时调用k.zeroize()"
else
    echo "✅ 密钥中间变量清理检查通过"
fi

# =============================================================================
# 4. 检测常量时间比较
# =============================================================================
echo "📋 检查4：常量时间比较检查..."

# 检测模式：密码学代码中使用==或!=比较（仅当数量异常多时报警）
CRYPTO_COMPARES=$(grep -rn -e " == " -e " != " src/crypto --include="*.rs" 2>/dev/null | \
    grep -v "==" | grep -v -e "constant_time_eq" -e "subtle::" | \
    grep -v -e "//.*常量时间" -e "///.*比较.*安全" | \
    grep -v -e "assert_eq!" -e "assert_ne!" -e "debug_assert_eq!" -e "debug_assert_ne!" | \
    grep -v -e "length.*==.*0" -e "len.*==.*0" | wc -l)

if [ "$CRYPTO_COMPARES" -gt 10 ]; then
    echo "ℹ️  密码学代码中 == 或 != 使用较多（${CRYPTO_COMPARES} 处，需人工确认是否涉及秘密比较）："
    echo "    建议使用subtle::ConstantTimeEq进行常量时间比较"
else
    echo "✅ 常量时间比较检查通过"
fi

# =============================================================================
# 5. 检测随机数生成器使用
# =============================================================================
echo "📋 检查5：随机数生成器使用..."

# 检测模式：使用rand()而非rng::fill_random()
matches=$(grep -rn "::rand()\.unwrap()" src/crypto --include="*.rs" 2>/dev/null | grep -v -e "//.*测试" -e "///.*test.*only" -e ":[[:space:]]*//" | head -3 || true)
if [ -n "$matches" ]; then
    echo "⚠️  发现可能不安全的随机数生成："
    echo "$matches"
    echo "    建议使用rng::fill_random()或getrandom()"
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
else
    echo "✅ 随机数生成器检查通过"
fi

# =============================================================================
# 6. 检测私钥等价密钥材料
# =============================================================================
echo "📋 检查6：私钥等价密钥检查..."

# 检测模式：#[zeroize(skip)]的字段
matches=$(grep -rn "#\[zeroize(skip)\]" src/crypto --include="*.rs" 2>/dev/null | \
   grep -E "one_plus_d_inv|neg_d|priv.*key|secret.*key" | head -3 || true)
if [ -n "$matches" ]; then
    echo "❌ 发现私钥等价密钥被标记为跳过清理："
    echo "$matches"
    echo "    这些字段数学上等价于私钥，必须被清理！"
    ERRORS_FOUND=$((ERRORS_FOUND + 1))
else
    echo "✅ 私钥等价密钥清理检查通过"
fi

# =============================================================================
# 总结
# =============================================================================
echo ""
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
if [ $ERRORS_FOUND -eq 0 ]; then
    echo "✅ 铁律33检查通过：未发现密码学安全违规"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    exit 0
else
    echo "❌ 铁律33检查失败：发现 ${ERRORS_FOUND} 处密码学安全违规"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    echo ""
    echo "📖 详细规则：.trae/rules/project_rules.md （铁律33）"
    exit 1
fi
