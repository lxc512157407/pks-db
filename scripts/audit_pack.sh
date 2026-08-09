#!/usr/bin/env bash
#
# audit_pack.sh — 把 src/ 下所有 .rs 文件按模块顺序打包成多个批次
#                （默认每批 50 个文件），供 DeepSeek 审核。
#
# 用法:
#   bash scripts/audit_pack.sh        # 每批 50 个文件
#   bash scripts/audit_pack.sh 30     # 每批 30 个文件
#   bash scripts/audit_pack.sh -h     # 查看帮助
#
# 行为:
#   1. 递归收集 src/**/*.rs（含测试脚本），嵌套目录全部展开；按模块路径排序，
#      同一目录里 mod.rs / lib.rs / main.rs（模块入口）排在最前。
#   2. 删除旧的 deepseek_audit/，重新生成最新副本：
#        deepseek_audit/batch_01/<扁平文件名>.rs ...
#        deepseek_audit/batch_01/_BATCH_MANIFEST.md   本批文件清单
#        deepseek_audit/INDEX.md                       全局批次索引
#   3. 文件名扁平化: storage/bitcask/mod.rs -> storage__bitcask__mod.rs
#      （带完整模块路径前缀，唯一且可溯源回 src）
#   4. 与上次快照对比，生成 deepseek_audit/CHANGES.md（新增/修改/删除），
#      方便迭代审核时聚焦本轮改动。快照存在 .audit_pack_snapshot.tsv（项目根，不在输出目录内）。
#
# 典型迭代流程:
#   打包 -> 把某个 batch_XX 文件夹整批发给 DeepSeek -> 按其意见改 src/ 原文件
#        -> 重新跑本脚本（旧副本自动删除）-> 看 CHANGES.md 聚焦复审改动 -> 循环
#
set -euo pipefail

# ---------------- 配置（按需修改）----------------
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SRC_DIR="$ROOT/src"
OUT_DIR="$ROOT/deepseek_audit"
SNAPSHOT="$ROOT/.audit_pack_snapshot.tsv"
SEP="__"                                  # 扁平文件名分隔符
ENTRY_FILES="mod.rs lib.rs main.rs"       # 模块入口文件，同目录内排最前
# ------------------------------------------------

usage() {
    sed -n '2,/^$/p' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
    exit 0
}

[[ "${1:-}" == "-h" || "${1:-}" == "--help" ]] && usage

BATCH_SIZE="${1:-50}"
[[ -d "$SRC_DIR" ]] || { echo "错误: 找不到源目录 $SRC_DIR" >&2; exit 1; }
[[ "$BATCH_SIZE" =~ ^[0-9]+$ && "$BATCH_SIZE" -gt 0 ]] || {
    echo "错误: 批大小必须是正整数，当前为 '$BATCH_SIZE'" >&2; exit 1; }

# ---- 选择文件指纹算法（用于变更对比）----
if   command -v sha256sum >/dev/null 2>&1; then HASH_CMD="sha256sum"
elif command -v md5sum    >/dev/null 2>&1; then HASH_CMD="md5sum"
else                                             HASH_CMD=""; fi

fingerprint() {
    # $1 = 绝对路径；输出 内容指纹（hash 或 降级的大小-时间）
    local f="$1"
    if [[ -n "$HASH_CMD" ]]; then
        "$HASH_CMD" "$f" | awk '{print $1}'
    else
        stat -c '%s-%Y' "$f" 2>/dev/null || stat -f '%z-%m' "$f"
    fi
}

# ---- 临时文件 ----
LIST="$(mktemp)"; LIST_KEY="$(mktemp)"; NEW_SNAP="$(mktemp)"; BATCH_RELS="$(mktemp)"
trap 'rm -f "$LIST" "$LIST_KEY" "$NEW_SNAP" "$BATCH_RELS"' EXIT

echo "► 收集 src/ 下的 .rs 文件 ..."
# 1) 收集所有相对路径（相对 src/）
( cd "$SRC_DIR" && find . -type f -name '*.rs' | sed 's|^\./||' ) > "$LIST"

TOTAL="$(grep -c '' "$LIST" || true)"
[[ "$TOTAL" =~ ^[0-9]+$ && "$TOTAL" -gt 0 ]] || { echo "错误: src/ 下没有 .rs 文件" >&2; exit 1; }

# 2) 排序：生成 <dir>\t<0|1>\t<file>\t<rel>，按 (目录, 入口优先, 文件名) 排序后取 rel
while IFS= read -r rel; do
    [[ -z "$rel" ]] && continue
    dir="${rel%/*}"; [[ "$dir" == "$rel" ]] && dir="."   # 根目录文件
    file="${rel##*/}"
    case " $ENTRY_FILES " in *" $file "*) e=0;; *) e=1;; esac
    printf '%s\t%d\t%s\t%s\n' "$dir" "$e" "$file" "$rel"
done < "$LIST" | sort -t$'\t' -k1,1 -k2,2n -k3,3 > "$LIST_KEY"

echo "► 共 $TOTAL 个文件，按模块装箱（每批至多 $BATCH_SIZE，同一模块不跨批切断）..."

# 3) 读旧快照（用于变更对比）
declare -A OLD_FP=()
had_snapshot=0
if [[ -f "$SNAPSHOT" ]]; then
    had_snapshot=1
    while IFS=$'\t' read -r p fp; do
        [[ -z "$p" ]] && continue
        OLD_FP["$p"]="$fp"
    done < "$SNAPSHOT"
fi

# 4) 清空重建输出目录
echo "► 清空并重建 $OUT_DIR ..."
rm -rf "$OUT_DIR"
mkdir -p "$OUT_DIR"

# 5) 模块感知装箱：同一模块（直接父目录）的文件不跨批切断；
#    小模块可合并凑满一批，大模块（>BATCH_SIZE）连续独占多批。
# 预计算每个直接父目录的文件数
declare -A DIR_COUNT=()
while IFS=$'\t' read -r d _ _ _; do
    [[ -z "$d" ]] && continue
    DIR_COUNT["$d"]=$(( ${DIR_COUNT["$d"]:-0} + 1 ))
done < "$LIST_KEY"

declare -a CHANGES_NEW=() CHANGES_MOD=() CHANGES_DEL=() INDEX_ROWS=()
declare -A seen=()
: > "$BATCH_RELS"                       # 当前批次累积的 rel 列表
batch_no=0; batch_count=0; CUR_BDIR=""; batch_first=""; batch_last=""; prev_dir="(init)"

# 关闭当前批次：写清单 + 索引行
close_batch() {
    (( batch_count > 0 )) || return 0
    local cnt="$batch_count"
    {
        echo "# 批次 ${batch_no}  （${cnt} 个文件）"
        echo
        echo "源路径（相对 \`src/\`，模块入口优先；同一模块不跨批切断）："
        echo
        sed 's/^/- `/' "$BATCH_RELS" | sed 's/$/`/'
    } > "$CUR_BDIR/_BATCH_MANIFEST.md"
    INDEX_ROWS+=( "| batch_$(printf '%02d' "$batch_no") | ${cnt} | \`${batch_first}\` … \`${batch_last}\` |" )
    : > "$BATCH_RELS"
    batch_count=0
}

while IFS=$'\t' read -r dir e file rel; do
    [[ -z "$rel" ]] && continue
    group_size="${DIR_COUNT[$dir]:-1}"
    need_new=0
    if (( batch_count == 0 )); then
        need_new=1                                     # 首批 / 刚关完
    elif (( batch_count >= BATCH_SIZE )); then
        need_new=1                                     # 当前批已满
    elif [[ "$dir" != "$prev_dir" ]] && (( group_size > BATCH_SIZE - batch_count )); then
        need_new=1                                     # 新模块组塞不进剩余空间 → 关旧批
    fi
    if (( need_new )); then
        close_batch
        batch_no=$((batch_no+1))
        CUR_BDIR="$OUT_DIR/$(printf 'batch_%02d' "$batch_no")"
        mkdir -p "$CUR_BDIR"
        batch_first="$rel"
    fi
    # 扁平文件名并复制
    flat="${rel//\//$SEP}"
    cp "$SRC_DIR/$rel" "$CUR_BDIR/$flat"
    echo "$rel" >> "$BATCH_RELS"
    batch_count=$((batch_count+1))
    batch_last="$rel"
    prev_dir="$dir"
    # 指纹 + 变更判定
    fp="$(fingerprint "$SRC_DIR/$rel")"
    printf '%s\t%s\n' "$rel" "$fp" >> "$NEW_SNAP"
    seen["$rel"]=1
    if [[ -n "${OLD_FP[$rel]+x}" ]]; then
        [[ "${OLD_FP[$rel]}" != "$fp" ]] && CHANGES_MOD+=("$rel")
    else
        CHANGES_NEW+=("$rel")
    fi
done < "$LIST_KEY"
close_batch          # 关最后一批
NBATCH="$batch_no"

# 删除的文件（旧快照里有，本轮没见到）
if (( had_snapshot )); then
    for p in "${!OLD_FP[@]}"; do
        [[ -z "${seen[$p]+x}" ]] && CHANGES_DEL+=("$p")
    done
fi

# 6) 更新快照
mv "$NEW_SNAP" "$SNAPSHOT"

# 7) 顶层索引 INDEX.md
{
    echo "# DeepSeek 审核包"
    echo
    echo "- 源目录: \`src/\`"
    echo "- 文件总数: ${TOTAL}"
    echo "- 批次数: ${NBATCH}（每批至多 ${BATCH_SIZE}，同一模块不跨批切断）"
    echo "- 生成时间: $(date '+%Y-%m-%d %H:%M:%S')"
    [[ -n "$HASH_CMD" ]] && echo "- 变更指纹算法: \`${HASH_CMD}\`"
    echo
    echo "## 批次索引"
    echo
    echo "| 批次 | 文件数 | 路径范围（相对 src/） |"
    echo "|------|-------:|----------------------|"
    if ((${#INDEX_ROWS[@]})); then
        printf '%s\n' "${INDEX_ROWS[@]}"
    fi
    echo
    echo "## 使用方法"
    echo
    echo "1. 每次审核一个 \`batch_XX\` 文件夹（内含 \`\`.rs\`\` 文件 + \`_BATCH_MANIFEST.md\` 清单）。"
    echo "2. 把整个文件夹的 \`\`.rs\`\` 文件发给 DeepSeek 审核。"
    echo "3. 按 DeepSeek 意见回到 \`src/\` 改**原始文件**（文件名前缀即模块路径：\`a__b__c.rs\` → \`src/a/b/c.rs\`）。"
    echo "4. 改完后重新运行 \`bash scripts/audit_pack.sh\`（旧副本自动删除），查看 \`CHANGES.md\` 聚焦复审本轮改动。"
} > "$OUT_DIR/INDEX.md"

# 8) 变更报告 CHANGES.md（仅在有旧快照时生成；首次运行跳过）
if (( had_snapshot )); then
    {
        echo "# 本轮改动（相对上次打包）"
        echo
        echo "- 新增: ${#CHANGES_NEW[@]}"
        echo "- 修改: ${#CHANGES_MOD[@]}"
        echo "- 删除: ${#CHANGES_DEL[@]}"
        echo
        if ((${#CHANGES_MOD[@]})); then
            echo "## 修改（修复后复审重点）"; echo
            for x in "${CHANGES_MOD[@]}"; do echo "- \`$x\`"; done
            echo
        fi
        if ((${#CHANGES_NEW[@]})); then
            echo "## 新增"; echo
            for x in "${CHANGES_NEW[@]}"; do echo "- \`$x\`"; done
            echo
        fi
        if ((${#CHANGES_DEL[@]})); then
            echo "## 删除"; echo
            for x in "${CHANGES_DEL[@]}"; do echo "- \`$x\`"; done
            echo
        fi
    } > "$OUT_DIR/CHANGES.md"
fi

# 9) 终端汇总
echo
echo "✔ 完成: $TOTAL 个文件 → $NBATCH 个批次"
echo "  输出目录: $OUT_DIR"
if (( had_snapshot )); then
    echo "  本轮改动: 修改 ${#CHANGES_MOD[@]} / 新增 ${#CHANGES_NEW[@]} / 删除 ${#CHANGES_DEL[@]}  →  $OUT_DIR/CHANGES.md"
else
    echo "  （首次运行，未生成 CHANGES.md；下次重打包会自动对比）"
fi
echo
echo "下一步: 从 $OUT_DIR/INDEX.md 选一个 batch_XX 文件夹，整批发给 DeepSeek 审核。"
