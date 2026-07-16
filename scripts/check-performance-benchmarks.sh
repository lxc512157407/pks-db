#!/bin/bash
# =============================================================================
# 铁律34：性能基准检查脚本
# 检测SIMD回退路径、算法复杂度注释、性能基准测试
# =============================================================================

set -e

echo "🔒 执行铁律34：性能基准检查..."

ERRORS_FOUND=0

# =============================================================================
# 1. 检测SIMD回退路径
# =============================================================================
echo "📋 检查1：SIMD回退路径检查..."

# 检测模式1：#[cfg(target_arch)]但没有非SIMD回退
# Windows Git Bash兼容性：简化检查逻辑
SIMD_FILES=$(grep -rn "cfg(target_arch.*x86_64\|cfg(target_arch.*aarch64" src/ --include="*.rs" -l || true)
SIMD_NO_FALLBACK=""
for file in $SIMD_FILES; do
    # 检查文件中是否有SIMD代码但没有fallback
    SIMD_CHECK=$(grep -A30 "#\[cfg(target_arch" "$file" 2>/dev/null | \
        grep -v "else\|fallback\|scalar" | \
        grep -E "std::arch::|std::simd\|core::simd|_mm256_|_mm_|neon_" | head -1 || true)
    if [ -n "$SIMD_CHECK" ]; then
        SIMD_NO_FALLBACK="$SIMD_NO_FALLBACK\n$file:发现SIMD代码可能缺少回退"
    fi
done

if [ -n "$SIMD_NO_FALLBACK" ]; then
    echo "⚠️  发现SIMD代码可能缺少非SIMD回退路径："
    echo -e "$SIMD_NO_FALLBACK" | head -5
    echo ""
    echo "修复建议："
    echo "  // ❌ 可能违规（无回退）"
    echo "  #[cfg(target_arch = \"x86_64\")]"
    echo "  fn process_fast(data: &[u8]) -> Vec<u8> {"
    echo "      // 使用AVX2指令"
    echo "  }"
    echo ""
    echo "  // ✅ 合规（有回退）"
    echo "  #[cfg(target_arch = \"x86_64\")]"
    echo "  fn process_fast(data: &[u8]) -> Vec<u8> {"
    echo "      // 使用AVX2指令"
    echo "  }"
    echo ""
    echo "  #[cfg(not(target_arch = \"x86_64\"))]"
    echo "  fn process_fast(data: &[u8]) -> Vec<u8> {"
    echo "      // 标量回退实现"
    echo "  }"
    ((ERRORS_FOUND++))
else
    echo "✅ SIMD回退路径检查通过"
fi

# 检测模式2：is_x86_feature_detected!但没有else分支
# Windows Git Bash兼容性：简化检查逻辑
CPU_DETECT_FILES=$(grep -r "is_x86_feature_detected!" src/ --include="*.rs" -l || true)
CPU_NO_ELSE=""
for file in $CPU_DETECT_FILES; do
    CPU_CHECK=$(grep -A20 "is_x86_feature_detected!" "$file" 2>/dev/null | \
        grep -v "else\|fallback\|scalar" | head -1 || true)
    if [ -n "$CPU_CHECK" ]; then
        CPU_NO_ELSE="$CPU_NO_ELSE\n$file:发现CPU特性检测可能缺少else分支"
    fi
done

if [ -n "$CPU_NO_ELSE" ]; then
    echo "⚠️  发现CPU特性检测可能缺少else分支："
    echo -e "$CPU_NO_ELSE" | head -3
    echo "    is_x86_feature_detected! 应该有对应的非AVX/非SIMD回退路径"
    ((ERRORS_FOUND++))
else
    echo "✅ CPU特性检测回退路径检查通过"
fi

# =============================================================================
# 2. 检测算法复杂度注释
# =============================================================================
echo "📋 检查2：算法复杂度注释检查..."

# 热路径函数（搜索、排序、索引相关）必须有复杂度注释
HOT_PATH_FUNCTIONS=$(grep -rn "fn.*search\|fn.*sort\|fn.*query\|fn.*lookup" src/ --include="*.rs" | \
    grep -v "///.*Complexity\|///.*O(\|///.*时间复杂度\|///.*空间复杂度" | head -10)

if [ -n "$HOT_PATH_FUNCTIONS" ]; then
    echo "⚠️  发现热路径函数缺少复杂度注释："
    echo "$HOT_PATH_FUNCTIONS"
    echo ""
    echo "修复建议："
    echo "  /// 搜索包含key的条目"
    echo "  /// # Complexity"
    echo "  /// - 时间复杂度：O(log n)"
    echo "  /// - 空间复杂度：O(1)"
    echo "  fn search(&self, key: &K) -> Option<&V>"
    ((ERRORS_FOUND++))
else
    echo "✅ 热路径函数复杂度注释检查通过"
fi

# 检测模式2：循环嵌套超过3层但无复杂度说明
if grep -rn "for.*for.*for.*for\|while.*while.*while" src/ --include="*.rs" | \
   grep -v "///.*O(n" | head -3; then
    echo "⚠️  发现深层嵌套循环但缺少复杂度注释："
    echo "    4层及以上嵌套循环建议添加O(n⁴)等复杂度说明"
    ((ERRORS_FOUND++))
else
    echo "✅ 深层嵌套循环复杂度注释检查通过"
fi

# =============================================================================
# 3. 检测性能基准测试存在性
# =============================================================================
echo "📋 检查3：性能基准测试检查..."

# 关键模块必须对应的基准测试
CRITICAL_MODULES=(
    "src/storage/vector"
    "src/storage/hnsw"
    "src/crypto"
)

for module in "${CRITICAL_MODULES[@]}"; do
    if [ -d "$module" ]; then
        # 检查是否有benches目录或benches/*.rs文件
        if ! ls "${module}/benches"/*.rs 2>/dev/null | head -1; then
            echo "⚠️  模块 $module 缺少性能基准测试："
            echo "    建议在 ${module}/benches/ 目录下添加 *_bench.rs 文件"
            ((ERRORS_FOUND++))
        fi
    fi
done

if [ $ERRORS_FOUND -eq 0 ]; then
    echo "✅ 关键模块基准测试检查通过"
else
    echo "⚠️  部分关键模块缺少基准测试"
fi

# =============================================================================
# 4. 检测缓存友好的数据结构
# =============================================================================
echo "📋 检查4：缓存友好性检查..."

# 检测模式：频繁遍历的结构体未使用repr(C)或repr(align)
if grep -rn "pub struct" src/storage/src/index --include="*.rs" | \
   xargs -I {} sh -c 'grep -A10 "pub struct" {} | grep -v "repr(C)\|repr(align)\|repr(packed)" | \
   grep -E "HashMap<|HashSet<|Vec<" | head -1' | head -3; then
    echo "⚠️  发现可能需要缓存对齐优化的数据结构："
    echo "    频繁遍历的结构体建议使用 #[repr(C)] 提高缓存命中率"
    ((ERRORS_FOUND++))
else
    echo "✅ 缓存友好性检查通过"
fi

# =============================================================================
# 5. 检测内存预分配
# =============================================================================
echo "📋 检查5：内存预分配检查..."

# 检测模式：Vec::new()后push超过10次（应使用with_capacity）
if grep -rn "let.*mut.*vec.*=.*Vec::new()" src/ --include="*.rs" | \
   xargs -I {} sh -c 'grep -A50 "let.*mut.*vec.*=.*Vec::new()" {} | grep -E "\.push\(" | \
   head -20 | wc -l | xargs -I {} echo "{}"' | grep -E "^[1-9][0-9]$|^20" | head -5; then
    echo "⚠️  发现Vec::new()后多次push，建议使用with_capacity预分配："
    echo ""
    echo "修复建议："
    echo "  // ❌ 可能违规（多次push导致重新分配）"
    echo "  let mut results = Vec::new();"
    echo "  for item in items {"
    echo "      results.push(process(item));"
    echo "  }"
    echo ""
    echo "  // ✅ 合规（预分配容量）"
    echo "  let mut results = Vec::with_capacity(items.len());"
    echo "  for item in items {"
    echo "      results.push(process(item));"
    echo "  }"
    ((ERRORS_FOUND++))
else
    echo "✅ 内存预分配检查通过"
fi

# =============================================================================
# 6. 检测延迟敏感路径的分配
# =============================================================================
echo "📋 检查6：延迟敏感路径检查..."

# 检测模式：延迟敏感函数（查询/请求处理）中有大型堆分配
LATENCY_SENSITIVE=$(grep -rn "fn.*query\|fn.*request\|fn.*handle" src/ src/executor --include="*.rs" | \
   xargs -I {} sh -c 'grep -A50 "fn.*query\|fn.*request" {} | grep -E "Vec::new\|Box::new\|HashMap::new" | \
   grep -v "//.*预.*分.*配\|///.*容量.*已知" | head -1' | head -3)

if [ -n "$LATENCY_SENSITIVE" ]; then
    echo "⚠️  发现延迟敏感路径可能有堆分配："
    echo "$LATENCY_SENSITIVE"
    echo "    建议使用with_capacity或对象池减少分配延迟"
    ((ERRORS_FOUND++))
else
    echo "✅ 延迟敏感路径检查通过"
fi

# =============================================================================
# 7. 检测批量操作优化
# =============================================================================
echo "📋 检查7：批量操作优化检查..."

# 检测模式：循环中单独插入而非批量插入
if grep -rn "for.*in.*{" src/storage --include="*.rs" | \
   xargs -I {} sh -c 'grep -A15 "for.*in.*{" {} | grep -E "insert\(|push\(" | \
   grep -v "extend\|insert_batch\|append_all" | head -1' | head -3; then
    echo "⚠️  发现循环中单独插入，可能需要批量优化："
    echo ""
    echo "修复建议："
    echo "  // ❌ 可能违规（每次插入加锁）"
    echo "  for item in items {"
    echo "      table.insert(item)?;"
    echo "  }"
    echo ""
    echo "  // ✅ 合规（批量插入）"
    echo "  table.insert_batch(items)?;"
    ((ERRORS_FOUND++))
else
    echo "✅ 批量操作优化检查通过"
fi

# =============================================================================
# 总结
# =============================================================================
echo ""
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
if [ $ERRORS_FOUND -eq 0 ]; then
    echo "✅ 铁律34检查通过：未发现性能基准违规"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    exit 0
else
    echo "⚠️  铁律34检查警告：发现 ${ERRORS_FOUND} 处性能改进建议"
    echo "    性能优化建议为非强制项，但建议在PR中说明为何不采纳"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    echo ""
    echo "📖 详细规则：.trae/rules/project_rules.md （铁律34）"
    exit 1
fi
