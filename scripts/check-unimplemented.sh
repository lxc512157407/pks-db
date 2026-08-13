#!/bin/bash
# 检测功能缺失/未实现代码（吸取 rust-lint + rust-guardian 设计思想）
#
# L1 检测：
#   1. todo!() / unimplemented!() / unreachable!() 宏调用
#   2. panic!("not implemented") / panic!("TODO") 等
#   3. TODO: / FIXME: / XXX: / HACK: 注释标记（opening_marker 算法）
#
# 设计精华（来自顶级开源库）：
#   - rust-lint 的 opening_marker：标记后必须跟 : ( 空格 行尾，避免误匹配 TODOLIST / 字符串字面量
#   - rust-lint 的 Test carve-out：tests/ / *_test.rs / #[cfg(test)] 块全部豁免
#   - rust-guardian / .gitignore 的 glob 白名单语法（不另起炉灶，对齐生态）
#   - rust-guardian 的 GitHub Actions ::error:: 注解格式（PR 上直接标红）
#
# 白名单文件（.unimplemented-ignore，.gitignore 语法）：
#   path/to/file.rs          整文件豁免
#   path/to/file.rs:L18      单行豁免
#   **/bench/**              目录 glob 豁免
#   *.bin.rs                 后缀 glob 豁免
#   # 开头为注释
#
# 用法: bash scripts/check-unimplemented.sh [目标目录]
# 默认: src
# 环境:
#   PKS_UNIMPL_WARN_ONLY=1   仅 Warning 不阻断（过渡期，与铁律 29 WARN_ONLY 同构）

set -euo pipefail

TARGET_DIR="${1:-src}"
WARN_ONLY="${PKS_UNIMPL_WARN_ONLY:-0}"
IGNORE_FILE="${PKS_UNIMPL_IGNORE:-scripts/.unimplemented-ignore}"

# ── 路径归一化：去掉前导 ./ 和反斜杠（兼容 Windows 路径）──
norm_path() {
    local p="$1"
    p="${p#./}"
    p="${p//\\//}"   # 反斜杠 → 正斜杠
    echo "$p"
}

# ── opening_marker 算法（吸取 rust-lint no_todo.rs，放宽至注释体内任意位置）──
# rust-lint 原版要求标记在注释行首；本项目存在 "S-3 TODO:" / "// TODO(A-44):" 等
# 带前缀标签的格式，因此放宽为：在注释体内搜索 word-boundary 的标记，
# 标记后必须跟 : ( 空格 行尾（非字母数字），避免误匹配 TODOLIST / 字符串字面量。
has_todo_marker() {
    local body="$1"   # 已剥离 // /* * 前缀的纯注释内容
    local marker rest next_char
    for m in TODO FIXME XXX HACK; do
        # 在 body 内查找 marker 作为独立单词
        local before after
        before="${body%%${m}*}"
        if [[ "$before" == "$body" ]]; then
            continue   # 未找到此 marker
        fi
        # marker 前一个字符必须是单词边界（非字母数字下划线）
        local prev_char="${before: -1}"
        if [[ -n "$prev_char" && "$prev_char" =~ [a-zA-Z0-9_] ]]; then
            continue   # 前继是单词字符，如 TODOLIST 里的 TODO
        fi
        # marker 后一个字符必须非字母数字下划线（rust-lint opening_marker 核心约束）
        after="${body#*${m}}"
        next_char="${after:0:1}"
        if [[ -z "$next_char" ]] || [[ ! "$next_char" =~ [a-zA-Z0-9_] ]]; then
            return 0
        fi
    done
    return 1
}

# ── Test carve-out 判定（吸取 rust-lint）──
# tests/ 目录、*_test.rs / *_tests.rs 文件、bin/ 目录（benchmark/cli）豁免
is_test_or_bin_file() {
    local f="$1"
    case "$f" in
        */tests/*|*/*_test.rs|*/*_tests.rs|*/tests.rs) return 0 ;;
        */bin/*|*/benches/*) return 0 ;;
        *) return 1 ;;
    esac
}

# ── 白名单加载与匹配（吸取 rust-guardian .guardianignore + .gitignore 语法）──
# 支持三种粒度：整文件 / 单行 / glob
load_ignore() {
    IGNORE_PATTERNS=()
    if [[ -f "$IGNORE_FILE" ]]; then
        while IFS= read -r line || [[ -n "$line" ]]; do
            line="${line%%#*}"          # 去注释
            line="${line#"${line%%[![:space:]]*}"}"   # ltrim
            line="${line%"${line##*[![:space:]]}"}"   # rtrim
            [[ -z "$line" ]] && continue
            IGNORE_PATTERNS+=("$line")
        done < "$IGNORE_FILE"
    fi
}

# 判定 file:line 是否被白名单豁免
# 匹配优先级：精确 file:L  >  glob file  >  glob 目录
is_ignored() {
    local file="$1"
    local line="$2"
    local pat
    for pat in "${IGNORE_PATTERNS[@]}"; do
        # 精确 file:line
        if [[ "$pat" == *":L"* ]]; then
            local pfile="${pat%:L*}"
            local pline="${pat##*:L}"
            pfile="$(norm_path "$pfile")"
            if [[ "$file" == "$pfile" && "$line" == "$pline" ]]; then
                return 0
            fi
            continue
        fi
        # glob 匹配（bash case 模式，支持 * ? []）
        case "$file" in
            $pat) return 0 ;;
        esac
    done
    return 1
}

# ── 主流程 ──
echo "== 功能缺失检测（todo! / unimplemented! / TODO 标记）=="
echo "  扫描:     $TARGET_DIR"
echo "  白名单:   $([[ -f "$IGNORE_FILE" ]] && echo "$IGNORE_FILE" || echo '(无)')"
echo "  模式:     $([[ "$WARN_ONLY" = "1" ]] && echo 'Warning（不阻断）' || echo 'Error（阻断 PR）')"
echo ""

load_ignore

VIOLATIONS=0
FILES_SCANNED=0

# 宏调用检测：todo! / unimplemented! / panic!("not impl*")
# 注：unreachable!() 是 Rust 惯用法（穷尽 match 的不可能分支），不是"未实现"，不检测。
MACRO_RE='(todo|unimplemented)!\(|panic!\("(not impl|TODO|todo|FIXME)'

# 注释标记检测由 is_opening_marker 二次过滤
COMMENT_MARKER_RE='(TODO|FIXME|XXX|HACK)'

scan_file() {
    local file="$1"
    local relpath
    relpath="$(norm_path "$file")"

    # Test carve-out
    if is_test_or_bin_file "$relpath"; then
        return
    fi

    local lineno=0
    local in_cfg_test=0
    while IFS= read -r line || [[ -n "$line" ]]; do
        lineno=$((lineno + 1))

        # #[cfg(test)] 块豁免（吸取 check-test-ratio.sh 逻辑）
        if [[ "$line" =~ ^[[:space:]]*#\[cfg\(test\)\] ]]; then
            in_cfg_test=1
        fi
        [[ "$in_cfg_test" = "1" ]] && continue

        # L1.a 宏调用检测
        if [[ "$line" =~ $MACRO_RE ]]; then
            if ! is_ignored "$relpath" "$lineno"; then
                echo "::error file=$file,line=$lineno::未实现宏（功能缺失）"
                echo "  $line" | sed 's/^[[:space:]]*//' | head -c 120
                echo ""
                VIOLATIONS=$((VIOLATIONS + 1))
            fi
            continue
        fi

        # L1.b 注释标记检测（仅 // 或 /* 或 * 开头的行）
        local trimmed
        trimmed="${line#"${line%%[![:space:]]*}"}"
        if [[ "$trimmed" =~ ^(//|/\*|\*) ]]; then
            if [[ "$line" =~ $COMMENT_MARKER_RE ]]; then
                # 剥离注释前缀（// /* *）得到纯注释体，再搜 word-boundary 标记
                local body="$trimmed"
                body="${body#\/\/}"       # 去 //
                body="${body#\/\*}"       # 去 /*
                body="${body#\*}"         # 去 *（块注释续行）
                body="${body#"${body%%[![:space:]]*}"}"   # ltrim
                if has_todo_marker "$body"; then
                    if ! is_ignored "$relpath" "$lineno"; then
                        echo "::error file=$file,line=$lineno::TODO/FIXME 标记（功能缺失信号，请实现或登记 issue）"
                        echo "  $line" | sed 's/^[[:space:]]*//' | head -c 120
                        echo ""
                        VIOLATIONS=$((VIOLATIONS + 1))
                    fi
                fi
            fi
        fi
    done < "$file"
}

for file in $(find "$TARGET_DIR" -name '*.rs' -not -name '*.back'); do
    FILES_SCANNED=$((FILES_SCANNED + 1))
    scan_file "$file"
done

echo ""
echo "== 检查结果 =="
echo "  扫描文件: $FILES_SCANNED"
echo "  违规:     $VIOLATIONS 条"

if [ "$VIOLATIONS" -gt 0 ]; then
    if [ "$WARN_ONLY" = "1" ]; then
        echo ""
        echo "⚠️  发现 $VIOLATIONS 条违规，WARN_ONLY=1 模式不阻断 PR。"
        echo "    新增 todo!/TODO 请同时加入 .unimplemented-ignore 白名单或直接实现。"
    else
        echo ""
        echo "❌ 功能缺失检测失败：存在未实现的 todo!/TODO 标记。"
        echo "    存量违规请加入 .unimplemented-ignore 白名单（.gitignore glob 语法）；"
        echo "    新增代码禁止引入 todo!/unimplemented!，必须完整实现。"
        exit 1
    fi
else
    echo "OK: 功能缺失检测通过"
fi
