#!/bin/bash
# =============================================================================
# 铁律31：并发安全检查脚本
# 检测裸共享状态、static mut、无锁保护的共享状态
# =============================================================================

set -e

echo "🔒 执行铁律31：并发安全检查..."

ERRORS_FOUND=0

# =============================================================================
# 1. 检测裸共享状态
# =============================================================================
echo "📋 检查1：裸共享状态（无锁保护的pub字段）..."

# 检测模式：pub xxx: Type（非RwLock/Mutex/Atomic）
# 排除特殊情况：#[doc(hidden)] pub、Copy类型、基本类型
PUB_FIELDS=$(grep -rn "^\\s*pub\\s+\\w+:" src/ --include="*.rs" | grep -v "RwLock" | grep -v "Mutex" | grep -v "Atomic" | grep -v "AtomicPtr" | grep -v "Arc" | grep -v "Rc" | grep -v "UnsafeCell" | grep -v "RefCell" | grep -v "Cell" | grep -v "once_" | grep -v "PhantomData" | grep -v "Sync" | grep -v "//.*并发安全" || true)

if [ -n "$PUB_FIELDS" ]; then
    echo "⚠️  发现可能需要同步保护的pub字段："
    echo "$PUB_FIELDS" | head -10
    echo ""
    echo "修复建议："
    echo "  // ❌ 可能违规"
    echo "  pub triples: HashSet<Triple>,"
    echo ""
    echo "  // ✅ 合规（添加RwLock保护）"
    echo "  pub triples: RwLock<HashSet<Triple>>,"
    echo ""
    echo "注意：需要手动审查这些字段是否真的需要并发保护"
    echo "      如果是单线程使用或使用&mut self，可以添加文档说明："
    echo "  /// # 线程安全约束"
    echo "  /// 此结构体不是线程安全的，所有修改操作要求 &mut self"
    ((ERRORS_FOUND++))
else
    echo "✅ 未发现裸共享状态"
fi

# =============================================================================
# 2. 检测static mut
# =============================================================================
echo "📋 检查2：裸可变静态变量..."

# 检测模式：static mut XXX
STATIC_MUT=$(grep -rn "static\\s+mut\\s+" src/ --include="*.rs" | grep -v "unsafe" | grep -v "//.*static mut" | grep -v "#![allow]" || true)

if [ -n "$STATIC_MUT" ]; then
    echo "❌ 发现static mut违规（裸可变静态变量）："
    echo "$STATIC_MUT"
    echo ""
    echo "修复建议："
    echo "  // ❌ 违规"
    echo "  static mut GLOBAL_STATE: HashMap<u64, Vec<u8>> = HashMap::new();"
    echo ""
    echo "  // ✅ 合规（使用RwLock包装）"
    echo "  use std::sync::RwLock;"
    echo "  static GLOBAL_STATE: RwLock<HashMap<u64, Vec<u8>>> = RwLock::new(HashMap::new());"
    ((ERRORS_FOUND++))
else
    echo "✅ 未发现static mut违规"
fi

# =============================================================================
# 3. 检测UnsafeCell的使用
# =============================================================================
echo "📋 检查3：UnsafeCell使用（需要文档说明）..."

UNSAFE_CELL=$(grep -rn "UnsafeCell<" src/ --include="*.rs" | grep -v "///.*#.*线程安全" | grep -v "//.*UnsafeCell用于" || true)

if [ -n "$UNSAFE_CELL" ]; then
    echo "⚠️ 发现UnsafeCell使用但缺少文档说明："
    echo "$UNSAFE_CELL" | head -5
    echo ""
    echo "修复建议："
    echo "  /// # 线程安全约束"
    echo "  /// 此字段使用UnsafeCell是因为XXX原因，"
    echo "  /// 调用者必须确保XXX"
    echo "  pub(crate) counter: UnsafeCell<usize>,"
    ((ERRORS_FOUND++))
else
    echo "✅ UnsafeCell使用都有文档说明"
fi

# =============================================================================
# 4. 检测多线程环境下的clone() + Arc::clone()
# =============================================================================
echo "📋 检查4：并发环境下的不当clone..."

# 检测模式：在并发相关代码中使用.clone()复制大数据结构
# Windows Git Bash兼容性：避免使用xargs，改用直接grep
CLONE_IN_CONCURRENT=$(grep -r "use.*std::sync::Arc\|use.*std::sync::Mutex\|use.*std::sync::RwLock" src/ --include="*.rs" -l | \
   xargs -I {} grep -n "\.clone()" "{}" 2>/dev/null | grep -v "//.*clone.*性能" | grep -v "///.*clone.*性能" | head -3 || true)

if [ -n "$CLONE_IN_CONCURRENT" ]; then
    echo "⚠️  可能存在高成本clone操作（并发代码中）："
    echo "$CLONE_IN_CONCURRENT"
    echo "建议：考虑使用Arc避免深拷贝，或添加文档说明clone的成本"
else
    echo "✅ 未发现高成本clone操作"
fi

# =============================================================================
# 5. 检测HashMap在多线程环境下的直接访问
# =============================================================================
echo "📋 检查5：HashMap并发访问检查..."

# 检测模式：pub xxx: HashMap（在并发代码中）
# Windows Git Bash兼容性：简化检查逻辑
HASHMAP_FIELDS=$(grep -rn "pub.*HashMap<" src/ --include="*.rs" | \
    grep -v "RwLock.*HashMap" | grep -v "Mutex.*HashMap" | head -5 || true)

if [ -n "$HASHMAP_FIELDS" ]; then
    echo "⚠️  可能需要在多线程环境使用RwLock的HashMap："
    echo "$HASHMAP_FIELDS"
    echo ""
    echo "修复建议："
    echo "  // ❌ 可能违规（如果在多线程环境）"
    echo "  pub cache: HashMap<String, Vec<u8>>,"
    echo ""
    echo "  // ✅ 合规（多线程环境）"
    echo "  pub cache: RwLock<HashMap<String, Vec<u8>>>,"
    echo "注意：需要人工确认这些字段是否真的在多线程环境使用"
    ((ERRORS_FOUND++))
else
    echo "✅ 未发现需要同步保护的HashMap"
fi

# =============================================================================
# 6. 检测RC和RefCell在多线程环境下的使用
# =============================================================================
echo "📋 检查6：RefCell/RC在多线程环境的误用..."

# 检测模式：thread::spawn + Rc/RefCell
# Windows Git Bash兼容性：简化检查逻辑
THREAD_FILES=$(grep -r "thread::spawn" src/ --include="*.rs" -l || true)
RC_IN_THREAD=""
for file in $THREAD_FILES; do
    RC_CHECK=$(grep -n "Rc<" "$file" 2>/dev/null | grep -v "//.*Rc.*性能" | head -1 || true)
    if [ -n "$RC_CHECK" ]; then
        RC_IN_THREAD="$RC_IN_THREAD\n$file:$RC_CHECK"
    fi
done

if [ -n "$RC_IN_THREAD" ]; then
    echo "⚠️  发现在thread中使用Rc（可能不安全）："
    echo -e "$RC_IN_THREAD" | head -3
    echo "建议：多线程环境使用Arc替代Rc"
    ((ERRORS_FOUND++))
else
    echo "✅ 未发现Rc在多线程环境的误用"
fi

# =============================================================================
# 总结
# =============================================================================
echo ""
echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
echo "⚠️  注意：并发安全检查主要是模式匹配，需要人工审查确认"
echo "    - 并发安全问题的误报率较高，请结合实际使用场景判断"
echo ""
if [ $ERRORS_FOUND -eq 0 ]; then
    echo "✅ 铁律31检查通过：未发现明显的并发安全违规"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    exit 0
else
    echo "⚠️  铁律31检查警告：发现 ${ERRORS_FOUND} 处疑似违规"
    echo "    请人工审查确认是否真的存在并发安全问题"
    echo "━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━"
    echo ""
    echo "📖 详细规则：.trae/rules/project_rules.md （铁律31）"
    exit 1
fi
