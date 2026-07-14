#!/bin/bash
# 铁律 25：插件命名规范检查
# 扫描 src/plugin/ 下所有 fn name(&self) -> &str 实现，
# 提取字符串字面量，用正则校验格式：<category>:<vendor>.<name>
#
# 用法: bash scripts/check-plugin-naming.sh
# 退出码: 0=全部合规, 1=存在违规

set -euo pipefail

# 正则：^(protocol|storage|security|observability|optimizer|index|embedding):[a-z][a-z0-9_]*\.[a-z][a-z0-9_]*$
REGEX='^(protocol|storage|security|observability|optimizer|index|embedding):[a-z][a-z0-9_]*\.[a-z][a-z0-9_]*$'

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(dirname "$SCRIPT_DIR")"

ERRORS=0
CHECKED=0

# --- 1. 扫描 src/plugin/ 内置插件的 name() ---

# 提取 fn name(&self) -> &str { "..." } 中的字符串字面量
# grep -A1 抓到 fn name 行和下一行（字符串通常紧跟）
extract_names() {
    local dir="$1"
    # 匹配模式：fn name(&self) 后面紧跟返回 &str 的字符串字面量
    # 兼容单行和多行写法，排除测试文件（*_tests.rs）
    grep -rA2 'fn name(&self)' "$dir" --include="*.rs" --exclude="*_tests.rs" 2>/dev/null \
        | grep -oE '"[^"]+"' \
        | tr -d '"' \
        | sort -u
}

# --- 2. 扫描 plugins/*/Cargo.toml crate name ---

check_crate_names() {
    local plugins_dir="$PROJECT_ROOT/plugins"
    if [ ! -d "$plugins_dir" ]; then
        return 0
    fi

    for toml in "$plugins_dir"/*/Cargo.toml; do
        [ -f "$toml" ] || continue
        # 提取 name = "pks-plugin-xxx" 或 name = "vendor-pks-plugin-xxx"
        local crate_name
        crate_name=$(grep -m1 '^name = ' "$toml" | sed 's/name = "//;s/"//')
        if [ -z "$crate_name" ]; then
            continue
        fi

        CHECKED=$((CHECKED + 1))

        # 校验 crate name 格式：pks-plugin-<cat>-<name> 或 <vendor>-pks-plugin-<cat>-<name>
        if echo "$crate_name" | grep -qE '^(pks-plugin|[a-z][a-z0-9_-]*-pks-plugin)-(proto|storage|sec|obs|opt|index|embed)-[a-z][a-z0-9-]*$'; then
            echo "  ✓ crate: $crate_name"
        else
            echo "  ✗ crate: $crate_name — 不符合 pks-plugin-<category>-<name> 规范"
            ERRORS=$((ERRORS + 1))
        fi
    done
}

# --- 3. 扫描 plugins/*/src/ 的 name() ---

check_plugin_names() {
    local dir="$1"
    local label="$2"

    for name in $(extract_names "$dir"); do
        CHECKED=$((CHECKED + 1))
        if echo "$name" | grep -qE "$REGEX"; then
            echo "  ✓ $label: $name"
        else
            echo "  ✗ $label: '$name' — 不符合 <category>:<vendor>.<name> 格式"
            ERRORS=$((ERRORS + 1))
        fi
    done
}

# --- 主流程 ---

echo "=== 铁律 25：插件命名规范检查 ==="
echo ""

echo "[1/2] 内置插件 name() (src/plugin/)"
check_plugin_names "$PROJECT_ROOT/src/plugin" "builtin"

echo ""
echo "[2/2] 插件 crate name (plugins/*/Cargo.toml)"
check_crate_names

echo ""
echo "--- 插件 name() 扫描（plugins/*/src/）---"
PLUGINS_SRC="$PROJECT_ROOT/plugins"
if [ -d "$PLUGINS_SRC" ]; then
    for plugin_dir in "$PLUGINS_SRC"/*/src; do
        [ -d "$plugin_dir" ] || continue
        local_name=$(basename "$(dirname "$plugin_dir")")
        check_plugin_names "$plugin_dir" "$local_name"
    done
fi

echo ""
if [ "$ERRORS" -eq 0 ]; then
    echo "✅ 全部合规（检查了 $CHECKED 个名称）"
    exit 0
else
    echo "❌ 发现 $ERRORS 处违规（共检查 $CHECKED 个名称）"
    echo ""
    echo "命名格式：<category>:<vendor>.<name>"
    echo "category: protocol|storage|security|observability|optimizer|index|embedding"
    echo "vendor:   pks（官方）或 vendor id（第三方）"
    echo "name:     snake_case 具体名"
    exit 1
fi
