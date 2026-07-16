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
if grep -rn "EcPoint::from_bytes" src/crypto --include="*.rs" | grep -v "is_on_curve" | grep -v "//.*点.*验证" | grep -v "///.*验证"; then
    echo "❌ 发现椭圆曲线点验证缺失违规："
    grep -rn "EcPoint::from_bytes" src/crypto --include="*.rs" | grep -v "is_on_curve" | grep -v "//.*点.*验证" | head -5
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
    ((ERRORS_FOUND++))
else
    echo "✅ 椭圆曲线点验证检查通过"
fi

# 检测模式2：公钥解密没有验证
if grep -rn "sm2_decrypt" src/crypto/sm2 --include="*.rs" | grep -v "is_on_curve" | grep -v "verify"; then
    echo "⚠️  SM2解密可能缺少C1点验证："
    grep -rn "sm2_decrypt" src/crypto/sm2 --include="*.rs" | grep -v "is_on_curve" | head -3
    ((ERRORS_FOUND++))
else
    echo "✅ SM2解密点验证检查通过"
fi

# 检测模式3：ECDH没有验证对端公钥
if grep -rn "sm2_ecdh\|ecdh" src/crypto/sm2 --include="*.rs" | grep -v "is_on_curve" | grep -v "verify"; then
    echo "⚠️  ECDH可能缺少对端公钥验证："
    grep -rn "sm2_ecdh\|ecdh" src/crypto/sm2 --include="*.rs" | grep -v "is_on_curve" | head -3
    ((ERRORS_FOUND++))
else
    echo "✅ ECDH公钥验证检查通过"
fi

# =============================================================================
# 2. 检测GCM计数器回绕检查
# =============================================================================
echo "📋 检查2：GCM计数器回绕检查..."

# 检测模式：wrapping_add但没有上限检查
if grep -rn "wrapping_add" src/crypto/sm4 --include="*.rs" | grep -v "check.*overflow\|上限\|MAX.*CNT" | grep -v "//.*wrapping.*回绕"; then
    echo "❌ 发现GCM计数器回绕检查缺失："
    grep -rn "wrapping_add" src/crypto/sm4 --include="*.rs" | grep -v "check.*overflow\|上限\|MAX.*CNT" | head -3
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
    ((ERRORS_FOUND++))
else
    echo "✅ GCM计数器回绕检查通过"
fi

# 检测模式2：validate_gcm_lengths函数缺失或没有长度上限
if ! grep -r "validate_gcm_lengths\|MAX_GCM.*CNT\|2\\s*\\*\\s*32" src/crypto/sm4 --include="*.rs" | grep -v "//.*长度.*检查"; then
    echo "⚠️  GCM长度校验可能缺失："
    echo "修复建议：在validate_gcm_lengths中添加"
    echo "  if data.len() > (1u32 << 30) * 16 {"
    echo "      return Err(PksError::GCMDataTooLarge);"
    echo "  }"
    ((ERRORS_FOUND++))
else
    echo "✅ GCM长度校验检查通过"
fi

# =============================================================================
# 3. 检测密钥材料清理
# =============================================================================
echo "📋 检查3：密钥材料清理检查..."

# 检测模式1：结构体包含密钥字段但没有Zeroize
if grep -rn "struct.*Key\|struct.*Secret" src/crypto --include="*.rs" | \
   xargs -I {} sh -c 'grep -L "key\|secret\|priv\|nonce" {} 2>/dev/null | \
   grep -v "zeroize\|#[zeroize]\|Zeroize" | grep -v "//.*密钥.*清理" | grep -v "///.*密钥.*测试"'; then
    echo "⚠️  发现可能缺少密钥清理的结构体："
    grep -rn "struct.*Key" src/crypto --include="*.rs" | \
    xargs -I {} sh -c 'grep -L "key\|secret\|priv\|nonce" {} 2>/dev/null | \
        grep -v "zeroize\|#[zeroize]\|Zeroize" | head -5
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
    ((ERRORS_FOUND++))
else
    echo "✅ 密钥材料清理检查通过"
fi

# 检测模式2：敏感中间变量未清除
if grep -rn "let.*k.*=.*\[" src/crypto --include="*.rs" | \
   grep -v "k\.zeroize()\|\\.zeroize()\|zeroize(&.*k)" | \
   grep -v "//.*k.*清理" | grep -v "///.*临时.*变量" | head -5; then
    echo "⚠️  发现可能未清除的密钥中间变量："
    echo "建议：在作用域结束时调用k.zeroize()"
    ((ERRORS_FOUND++))
else
    echo "✅ 密钥中间变量清理检查通过"
fi

# =============================================================================
# 4. 检测常量时间比较
# =============================================================================
echo "📋 检查4：常量时间比较检查..."

# 检测模式：密码学代码中使用==或!=比较
CRYPTO_COMPARES=$(grep -rn " == \| != " src/crypto --include="*.rs" | \
    grep -v "==" | grep -v "constant_time_eq\|subtle::" | \
    grep -v "//.*常量时间\|///.*比较.*安全" | \
    grep -v "assert_eq!\|assert_ne!\|debug_assert_eq!\|debug_assert_ne!" | \
    grep -v "length.*==.*0\|len.*==.*0" | wc -l)

if [ "$CRYPTO_COMPARES" -gt 10 ]; then
    echo "⚠️  发现密码学代码中可能使用==或!=（超过10处）："
    echo "    建议使用subtle::ConstantTimeEq进行常量时间比较"
    ((ERRORS_FOUND++))
else
    echo "✅ 常量时间比较检查通过"
fi

# =============================================================================
# 5. 检测随机数生成器使用
# =============================================================================
echo "📋 检查5：随机数生成器使用..."

# 检测模式：使用rand()而非rng::fill_random()
if grep -rn "::rand()\\.unwrap()" src/crypto --include="*.rs" | grep -v "//.*测试.*代码\|///.*test.*only" | head -3; then
    echo "⚠️  发现可能不安全的随机数生成："
    echo "    建议使用rng::fill_random()或getrandom()"
    ((ERRORS_FOUND++))
else
    echo "✅ 随机数生成器检查通过"
fi

# =============================================================================
# 6. 检测私钥等价密钥材料
# =============================================================================
echo "📋 检查6：私钥等价密钥检查..."

# 检测模式：#[zeroize(skip)]的字段
if grep -r "#\\[zeroize(skip)\\]" src/crypto --include="*.rs" | \
   grep -E "one_plus_d_inv|neg_d|priv.*key|secret.*key" | head -3; then
    echo "❌ 发现私钥等价密钥被标记为跳过清理："
    echo "    这些字段数学上等价于私钥，必须被清理！"
    ((ERRORS_FOUND++))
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
