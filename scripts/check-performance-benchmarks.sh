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

# 检测模式1：含 cfg(target_arch) 与 SIMD intrinsics 但整个文件无回退分支
# 整个文件粒度：只要文件中出现 else/fallback/scalar/cfg(not(...)) 即视为已有回退
SIMD_NO_FALLBACK=""
for file in $(grep -rln -e "cfg(target_arch" src/ --include="*.rs" 2>/dev/null); do
    # 文件中是否含 SIMD intrinsics
    simd_hit=$(grep -E "std::arch::|std::simd|core::simd|_mm256_|_mm_|neon_" "$file" 2>/dev/null | head -1 || true)
    if [ -n "$simd_hit" ]; then
        # 整个文件扫描回退标记
        if ! grep -qE "else|fallback|scalar|cfg\(not\(target_arch" "$file" 2>/dev/null; then
            SIMD_NO_FALLBACK="${SIMD_NO_FALLBACK}${file}:发现SIMD代码可能缺少回退"$'\n'
        fi
    fi
done

if [ -n "$SIMD_NO_FALLBACK" ]; then
    echo "⚠️  发现SIMD代码可能缺少非SIMD回退路径："
    echo "$SIMD_NO_FALLBACK" | head -5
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
else
    echo "✅ SIMD回退路径检查通过"
fi

# 检测模式2：is_x86_feature_detected! 但整个文件无 else/fallback 分支
CPU_NO_ELSE=""
for file in $(grep -rln "is_x86_feature_detected!" src/ --include="*.rs" 2>/dev/null); do
    if ! grep -qE "else|fallback|scalar" "$file" 2>/dev/null; then
        CPU_NO_ELSE="${CPU_NO_ELSE}${file}:发现CPU特性检测可能缺少else分支"$'\n'
    fi
done

if [ -n "$CPU_NO_ELSE" ]; then
    echo "⚠️  发现CPU特性检测可能缺少else分支："
    echo "$CPU_NO_ELSE" | head -3
    echo "    is_x86_feature_detected! 应该有对应的非AVX/非SIMD回退路径"
else
    echo "✅ CPU特性检测回退路径检查通过"
fi

# =============================================================================
# 2. 检测算法复杂度注释
# =============================================================================
echo "📋 检查2：算法复杂度注释检查..."

# 热路径函数（搜索、排序、索引相关）必须有复杂度注释（启发式提示，不计错误）
HOT_PATH_FUNCTIONS=$(grep -rn -e "fn.*search" -e "fn.*sort" -e "fn.*query" -e "fn.*lookup" src/ --include="*.rs" 2>/dev/null \
   | grep -v -e "_tests.rs:" -e "_boundary_tests.rs:" -e "tests.rs:" -e ":[[:space:]]*//" \
   | grep -v -e "///.*Complexity" -e "///.*O(" -e "///.*时间复杂度" -e "///.*空间复杂度" | head -10 || true)

if [ -n "$HOT_PATH_FUNCTIONS" ]; then
    echo "ℹ️  发现热路径函数可能缺少复杂度注释（需人工确认）："
    echo "$HOT_PATH_FUNCTIONS"
    echo ""
    echo "修复建议："
    echo "  /// 搜索包含key的条目"
    echo "  /// # Complexity"
    echo "  /// - 时间复杂度：O(log n)"
    echo "  /// - 空间复杂度：O(1)"
    echo "  fn search(&self, key: &K) -> Option<&V>"
else
    echo "✅ 热路径函数复杂度注释检查通过"
fi

# 检测模式2：循环嵌套超过3层但无复杂度说明（启发式提示，不计错误）
matches=$(grep -rn -e "for.*for.*for.*for" -e "while.*while.*while" src/ --include="*.rs" 2>/dev/null \
   | grep -v -e "_tests.rs:" -e "_boundary_tests.rs:" -e "tests.rs:" -e ":[[:space:]]*//" \
   | grep -v -e "///.*O(n" | head -3 || true)
if [ -n "$matches" ]; then
    echo "ℹ️  发现深层嵌套循环但缺少复杂度注释（需人工确认）："
    echo "$matches"
    echo "    4层及以上嵌套循环建议添加O(n⁴)等复杂度说明"
else
    echo "✅ 深层嵌套循环复杂度注释检查通过"
fi

# =============================================================================
# 3. 检测性能基准测试存在性
# =============================================================================
echo "📋 检查3：性能基准测试检查..."

# 关键模块必须有对应的基准测试（模块级 benches/ 或顶层 benches/ 均可）
CRITICAL_MODULES=(
    "src/storage/vector"
    "src/storage/hnsw"
    "src/crypto"
)

for module in "${CRITICAL_MODULES[@]}"; do
    if [ -d "$module" ]; then
        # 模块级 benches/ 或顶层 benches/ 引用该模块关键词均视为已有基准测试
        module_bench=""
        if ls "${module}/benches"/*.rs >/dev/null 2>&1; then
            module_bench="yes"
        elif grep -rl -e "storage/vector" -e "storage/hnsw" -e "crypto" benches/ >/dev/null 2>&1; then
            module_bench="yes"
        fi
        if [ -z "$module_bench" ]; then
            echo "⚠️  模块 $module 缺少性能基准测试："
            echo "    建议在 ${module}/benches/ 或顶层 benches/ 目录下添加 *_bench.rs 文件"
            ERRORS_FOUND=$((ERRORS_FOUND + 1))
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

# 检测模式：频繁遍历的结构体未使用repr(C)或repr(align)（启发式提示，不计错误）
# 扫描 storage 下的 index 相关 pub struct
matches=$(grep -rn "pub struct" src/storage --include="*.rs" 2>/dev/null \
   | grep -v -e "_tests.rs:" -e "_boundary_tests.rs:" -e "tests.rs:" -e ":[[:space:]]*//" \
   | head -3 || true)
if [ -n "$matches" ]; then
    echo "ℹ️  发现 storage 下 pub struct（需人工确认是否需要 #[repr(C)] 缓存对齐）："
    echo "$matches"
    echo "    频繁遍历的结构体建议使用 #[repr(C)] 提高缓存命中率"
else
    echo "✅ 缓存友好性检查通过"
fi

# =============================================================================
# 5. 检测内存预分配
# =============================================================================
echo "📋 检查5：内存预分配检查..."

# 检测模式：Vec::new()后push超过10次（应使用with_capacity）（启发式提示，不计错误）
# 注：此检查过于宽泛，仅作信息提示
echo "ℹ️  内存预分配检查为启发式提示，请人工审查 Vec::new() 后多次 push 的场景"
echo "    修复建议：已知容量时使用 Vec::with_capacity(items.len()) 预分配"
echo "✅ 内存预分配检查完成（启发式）"

# =============================================================================
# 6. 检测延迟敏感路径的分配
# =============================================================================
echo "📋 检查6：延迟敏感路径检查..."

# 检测模式：延迟敏感函数（查询/请求处理）中有大型堆分配（启发式提示，不计错误）
LATENCY_SENSITIVE=$(grep -rn -e "fn.*query" -e "fn.*request" -e "fn.*handle" src/ src/executor --include="*.rs" 2>/dev/null \
   | grep -v -e "_tests.rs:" -e "_boundary_tests.rs:" -e "tests.rs:" -e ":[[:space:]]*//" \
   | head -3 || true)

if [ -n "$LATENCY_SENSITIVE" ]; then
    echo "ℹ️  发现延迟敏感路径函数（需人工确认是否有不必要的堆分配）："
    echo "$LATENCY_SENSITIVE"
    echo "    建议使用with_capacity或对象池减少分配延迟"
else
    echo "✅ 延迟敏感路径检查通过"
fi

# =============================================================================
# 7. 检测批量操作优化
# =============================================================================
echo "📋 检查7：批量操作优化检查..."

# 检测模式：循环中单独插入而非批量插入（启发式提示，不计错误）
matches=$(grep -rn "for.*in.*{" src/storage --include="*.rs" 2>/dev/null \
   | grep -v -e "_tests.rs:" -e "_boundary_tests.rs:" -e "tests.rs:" -e ":[[:space:]]*//" \
   | head -3 || true)
if [ -n "$matches" ]; then
    echo "ℹ️  发现循环中可能单独插入（需人工确认是否需要批量优化）："
    echo "$matches"
    echo ""
    echo "修复建议："
    echo "  // ❌ 可能违规（每次插入加锁）"
    echo "  for item in items {"
    echo "      table.insert(item)?;"
    echo "  }"
    echo ""
    echo "  // ✅ 合规（批量插入）"
    echo "  table.insert_batch(items)?;"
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
