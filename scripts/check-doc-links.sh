#!/usr/bin/env bash
# 文档↔代码一致性检查：源码引用悬空扫描（2026-10-08 两轮全仓核验沉淀）
#
# 检查什么：docs/**/*.md、AGENTS.md 中引用本仓源码路径（`crates/...`、`src/...`、
# markdown 链接 ../crates/... 等）的引用目标是否真实存在。
# 背景：plan34 crate 拆分 + 多轮"单文件拆目录"重构后，文档里积累了 200+ 处
# 指向旧路径的悬空引用（docs/architecture.md 曾引用已不存在的 backend_impl.rs，
# docs/deep-dive/* 大量引用拆分前的 src/storage/... 单体布局）。2026-10-08 两轮
# 核验清零后，本脚本固化为提交前门禁，防止再次脱档。
#
# 两个已知陷阱（脚本内置对策，勿删）：
# 1. Windows 下 ugrep/grep 管道输出可能带 \r（CRLF），直接 [ -e "$p\r" ] 永假
#    → 2026-10-08 实测 ugrep 7.8.4 WIN64 会，把 60+ 存在的文件误报为悬空。
#    对策：所有 grep 输出过 tr -d '\r'；自检节用已知样本验证存在性判定本身。
# 2. 相对链接的基目录：docs/deep-dive/x.md 里的 ../../ 相对 deep-dive/ 解析，
#    不是 docs/。对策：按引用所在文档逐个计算基准。
#
# 用法：bash scripts/check-doc-links.sh
#   --no-selftest  跳过自检（不建议；自检 <1s）
# 退出码：0=通过，1=发现悬空引用，2=自检失败（工具环境问题，先修环境再查文档）
#
# 豁免维护规则（EXEMPT 数组）：
# - 只豁免"有意保留的历史坐标"，每条必须带理由注记；
# - 新增豁免 = 承认文档与代码永久不一致，宁可修文档；
# - 历史快照（ROADMAP1.md、带日期的评审报告）整体跳过，不逐条豁免。
# - 映射表（map_old_to_new）维护时机：新 crate 拆出、或某目录整体搬家时追加
#   一行映射；映射只是提示，最终裁决仍是目标存在性。

set -euo pipefail

ROOT="$(git rev-parse --show-toplevel 2>/dev/null || pwd)"
cd "$ROOT"

SELFTEST=1
[ "${1:-}" = "--no-selftest" ] && SELFTEST=0

# ── 自检：文件存在性判定本身可信吗？（教训：门禁两段 grep 全 0 时先怀疑工具）──
if [ "$SELFTEST" = 1 ]; then
    # 已知必然存在的样本（仓库级 + 文件级各一）
    for probe in AGENTS.md crates/pks-hooks/src/lib.rs; do
        if [ ! -e "$probe" ]; then
            echo "[SELFCHECK-FAIL] 存在性判定失灵：$probe 应存在却判否（疑似 CRLF/工作目录问题）"
            echo "  排查：cd $ROOT 后手工 ls $probe；确认脚本自身未被 CRLF 改写（用 bash scripts/... 调起）"
            exit 2
        fi
    done
    # 已知必然不存在的样本（防 [ -e ] 恒真）
    if [ -e "crates/__nonexistent_probe__.rs" ]; then
        echo "[SELFCHECK-FAIL] 存在性判定恒真：__nonexistent_probe__ 不应存在"
        exit 2
    fi
fi

# ── plan34 拆分映射：旧 src/ 单体布局 → 新 crate 家（特异性长的在前）──
map_old_to_new() {
    local old="$1"
    case "$old" in
        src/storage/vector/*)          echo "crates/pks-vector/src/storage/vector/${old#src/storage/vector/}" ;;
        src/storage/diskann/*)         echo "crates/pks-vector/src/storage/diskann/${old#src/storage/diskann/}" ;;
        src/storage/bitcask/*)         echo "crates/pks-bitcask/src/bitcask/${old#src/storage/bitcask/}" ;;
        src/storage/pax_backend/*)     echo "crates/pks-storage/src/pax_backend/${old#src/storage/pax_backend/}" ;;
        src/storage/secondary_index/*) echo "crates/pks-executor/src/secondary_index/${old#src/storage/secondary_index/}" ;; # 空间修正：plan34 随 executor 迁出
        src/storage/saga/*)            echo "crates/pks-storage/src/saga/${old#src/storage/saga/}" ;;
        src/storage/gpu/*)             echo "crates/pks-gpu/src/${old#src/storage/gpu/}" ;;
        src/storage/kg_reasoner/*)     echo "crates/pks-graph/src/storage/kg_reasoner/${old#src/storage/kg_reasoner/}" ;;
        src/storage/graph_rag/*)       echo "crates/pks-graph/src/storage/graph_rag/${old#src/storage/graph_rag/}" ;;
        src/storage/auto_embed/*)      echo "crates/pks-graph/src/storage/auto_embed/${old#src/storage/auto_embed/}" ;;
        src/storage/learned_index_pla/*) echo "crates/pks-learned-index/src/storage/learned_index_pla/${old#src/storage/learned_index_pla/}" ;;
        src/storage/bm25/*)            echo "crates/pks-fulltext/src/bm25/${old#src/storage/bm25/}" ;;
        src/storage/*)                 echo "crates/pks-storage/src/${old#src/storage/}" ;;
        src/crypto/*)                  echo "crates/pks-crypto/src/crypto/${old#src/crypto/}" ;;
        src/mcp/*)                     echo "crates/pks-mcp/src/${old#src/mcp/}" ;;
        src/executor/*)                echo "crates/pks-executor/src/${old#src/executor/}" ;;
        src/plugin/*)                  echo "crates/pks-engine/src/plugin/${old#src/plugin/}" ;;
        src/auth/*)                    echo "crates/pks-auth/src/${old#src/auth/}" ;;
        *)                             echo "" ;;
    esac
}

# 有意保留的豁免（历史坐标；新条目必须带理由注记）
EXEMPT=(
    "src/error.rs"                    # AUDIT-SOP 门禁行自带勘误注记（2026-09-05 修正文）
    "src/mcp/server/mod.rs"           # AUDIT-SOP 同上，同一行勘误
    "src/executor/state.rs"           # GOVERNANCE 决议表历史坐标（记录当时修复位置）
    "src/mcp/server/rmcp_engine.rs"   # GOVERNANCE 决议表历史坐标
    "src/storage/pax_backend/backend_impl.rs"  # GOVERNANCE 决议表历史坐标（单文件时代路径）
    "src/auth/jwt_middleware.rs"      # token-identity-map.md 明注"备选方案未采用，该文件从未创建"
    "src/hooks/mod.rs"                # root src/hooks/ 转发 shim（AGENTS.md 提及；失效先核对再除名）
    "src/main.rs"                     # 主二进制入口，root src/ 布局仍在役
)

is_exempt() {
    local p
    for p in "${EXEMPT[@]}"; do
        [ "$1" = "$p" ] && return 0
    done
    return 1
}

# 历史快照/归档/他人 WIP 整体跳过（时点记录改动即造假；WIP 按 git status 动态判定）
# 时点目录：批次报告/审计快照/计划台账/专利快照——引用旧路径是写作时点的事实
# 时点文件：文件名带 YYYYMMDD 日期的设计/评审文档 + 指名快照
is_snapshot() {
    case "$1" in
        docs/ROADMAP1.md) return 0 ;;
        docs/archive/*|docs/archive-*) return 0 ;;
        docs/reports/*|docs/codeview/*|docs/patents/*|docs/review/*|docs/research/*) return 0 ;;
        docs/plans/*) return 0 ;;
        docs/audit/*|docs/audit-reports/*) return 0 ;;
        docs/code-quality/*|docs/deep-dive/DSQP_ALIGNMENT_*|docs/test-system-audit-*) return 0 ;;
        docs/deep-dive/safegcd-design.md) return 0 ;;                       # 外部 secp256k1 参照注记
        *) return 1 ;;
    esac
}
# 带日期文件名（YYYYMMDD）= 时点快照（决策记录/验证报告），引用按写作时点判
is_dated() {
    case "$(basename "$1")" in
        *[0-9][0-9][0-9][0-9][0-9][0-9][0-9][0-9]*.md) return 0 ;;
        *) return 1 ;;
    esac
}
# 同事活跃 WIP 文档（在写作中的文档不扫，避免噪音；移交后从此除名）
is_wip() {
    case "$1" in
        docs/design/index-change-buffer-20261007.md|docs/sql-compat-full-plan.md|docs/plans/plan60-*) return 0 ;;
        *) return 1 ;;
    esac
}

# 单个引用裁决：OK 静默；旧布局打印提示（算 FAIL）；悬空打印举报（算 FAIL）
# 注：bash [ -e "file.rs/" ] 恒假（文件路径带斜杠）——文档里写成 wrap.rs/ 的链接
# 会误报，故统一剥掉尾部斜杠后再判存在性。
# 路径归一化不用 realpath：Git Bash 下 realpath -m "docs/../../x" 在某些 cwd
# 组合下多上跳一层（2026-10-08 踩坑，wrap.rs 单测触发），改用纯 bash 折叠。
normalize_rel() {
    local base="$1" ref="$2" out="" seg
    local -a stack=()
    # 基准也折叠
    local IFS='/'
    local -a bparts=($base) rparts=($ref)
    for seg in "${bparts[@]}"; do
        [ -z "$seg" ] || [ "$seg" = "." ] && continue
        if [ "$seg" = ".." ]; then
            unset 'stack[${#stack[@]}-1]' 2>/dev/null || true
        else
            stack+=("$seg")
        fi
    done
    for seg in "${rparts[@]}"; do
        [ -z "$seg" ] || [ "$seg" = "." ] && continue
        if [ "$seg" = ".." ]; then
            [ "${#stack[@]}" -gt 0 ] && unset 'stack[${#stack[@]}-1]' 2>/dev/null || true
        else
            stack+=("$seg")
        fi
    done
    [ "${#stack[@]}" -gt 0 ] && out="${stack[*]}" && out="${out// //}"
    echo "$out"
}
check_ref() {
    local doc="$1" ref="$2" base p mapped
    ref="${ref%/}"
    base="$(dirname "$doc")"
    case "$ref" in
        ../*) p="$ROOT/$(normalize_rel "$base" "$ref")" ;;
        *)    p="$ROOT/$ref" ;;
    esac
    [ -e "$p" ] && return 0
    mapped="$(map_old_to_new "${ref#../}")"
    if [ -n "$mapped" ] && [ -e "$ROOT/$mapped" ]; then
        echo "$doc -> $ref （旧布局，今在 $mapped）"
        return 0
    fi
    if is_exempt "${ref#../}"; then return 0; fi
    echo "$doc -> $ref"
}

# ── 主扫描（临时文件收集结果，规避管道子 shell 丢失计数）──
OUT="$(mktemp)"; ERR="$(mktemp)"
trap 'rm -f "$OUT" "$ERR"' EXIT

find AGENTS.md docs -name '*.md' -type f 2>/dev/null | tr -d '\r' | while IFS= read -r doc; do
    doc="${doc//\\//}"
    is_snapshot "$doc" && continue
    is_dated "$doc" && continue
    is_wip "$doc" && continue
    [ -e "$doc" ] || continue
    {
        # 行号后缀形态一并捕获（`path:123` / `path/:123` / `path:12-34`），剥掉行号再验路径
        grep -oE '`(crates|src)/[A-Za-z0-9_/.-]+(/?:[0-9]+(-[0-9]+)?)?`' "$doc" 2>/dev/null | tr -d '`\r' | sed -E 's#/:([0-9]+(-[0-9]+)?)$##; s#:([0-9]+(-[0-9]+)?)$##'
        grep -oE '\]\((\.\./)+(crates|src)/[A-Za-z0-9_/.-]+(/?:[0-9]+(-[0-9]+)?)?\)' "$doc" 2>/dev/null | sed -E 's/^\]\(//; s/\)$//' | tr -d '\r' | sed -E 's#/:([0-9]+(-[0-9]+)?)$##; s#:([0-9]+(-[0-9]+)?)$##'
    } | sort -u | while IFS= read -r ref; do
        check_ref "$doc" "${ref%/}"
    done
    # pass2：裸引用（无反引号上下文，如表格单元格/正文里的 src/... 或 file:// 旧链）——
    # 先剥 fenced code block（```...``` 内示例代码按写作时点判，不算引用），
    # 再剥反引号 span（pass1 已覆盖），再剥 markdown 链接目标 ](...)
    # （否则链接目标尾部的 src/... 会被误当裸引用——显示文字才是要查的）。
    # 用 awk 逐字符游标避免 grep 无前看断言。
    awk '
        /^```/ { infence = !infence; next }
        infence { next }
        { gsub(/`[^`]*`/, ""); gsub(/\]\([^)]*\)/, "]"); print }
    ' "$doc" 2>/dev/null | tr -d '\r' | awk '
        {
            s = $0
            while (match(s, /(^|[^A-Za-z0-9_.\/-])(crates|src)\/[A-Za-z0-9_\/.-]+\.rs/)) {
                m = substr(s, RSTART, RLENGTH)
                sub(/^[^A-Za-z0-9_\/]/, "", m)
                print m
                s = substr(s, RSTART + RLENGTH)
            }
        }
    ' | sort -u | while IFS= read -r ref; do
        check_ref "$doc" "${ref%/}"
    done
done > "$OUT" 2>"$ERR" || true

N=$(grep -c . "$OUT" || true)
if [ "$N" -gt 0 ]; then
    echo "[FAIL] 文档悬空源码引用 ${N} 处（修复或按头部规则登记豁免）："
    cat "$OUT"
    echo ""
    echo "修复三选一：① 改文档指向现路径；② 目录拆分场景补 map_old_to_new 映射；③ 确属历史坐标则入 EXEMPT 并注理由。"
    exit 1
fi

# ── pass3：计数声称回归（文档声称数 vs 代码事实）──
# 背景：2026-10-08 两轮核验发现文档计数系统性滞后（挂载点 13→14、适配器 16→18、
# crate 29→31，均已被代码演进抛下）。此类偏差没有任何路径特征可查，只能对拍。
# 代码事实（口径固定，写入此处防各人说各数）：
#   挂载点 = PksHook trait 内数据流方法数（name/mutates_result/is_leader/leader_addr
#            是 trait 元方法不是挂载点，故按 on_/before_/after_ 命名计数）
#   适配器 = 全仓 impl PksHook for 且路径不含 test（engine 内 16 + engine 外 2）
#   crate  = crates/ 一级目录数
count_fail() {
    echo "[FAIL] 计数声称与代码事实不符：$1"
    echo "  修复：把文档声称改成上面的代码事实（这是代码现实，不是文档口径问题）。"
    exit 1
}

TRAIT_BLOCK='awk "/pub trait PksHook/{inb=1; depth=0} inb{ o=gsub(/\{/,\"{\"); c=gsub(/\}/,\"}\"); depth+=o-c; if(depth==0 && (o>0||c>0) && NR>1) exit; print }"'
MOUNT_ACTUAL="$(eval "$TRAIT_BLOCK" crates/pks-hooks/src/lib.rs 2>/dev/null | grep -cE '^[[:space:]]+fn (on_|before_|after_)[a-z_]*\(')"
READ_ACTUAL="$(eval "$TRAIT_BLOCK" crates/pks-hooks/src/lib.rs 2>/dev/null | grep -cE '^[[:space:]]+fn (on_query|before_scan|on_result)\(')"
WRITE_ACTUAL=$(( MOUNT_ACTUAL - READ_ACTUAL ))
ADAPTER_ACTUAL="$(grep -rn "impl PksHook for" crates/ --include='*.rs' 2>/dev/null | grep -vE 'test' | wc -l)"
ADAPTER_ENGINE="$(grep -rn "impl PksHook for" crates/pks-engine --include='*.rs' 2>/dev/null | grep -vE 'test' | wc -l)"
ADAPTER_OUTER=$(( ADAPTER_ACTUAL - ADAPTER_ENGINE ))
CRATE_ACTUAL="$(find crates -maxdepth 1 -mindepth 1 -type d 2>/dev/null | wc -l)"

# 声称扫描（awk 逐数游标：数字前边界必须是行首或非字母数字——挡掉 "P2 挂载点"/
# "plan34 crate" 这类把编号当计数的误匹配；限定词分类挡掉组件计数误判）。
# ⚠️ awk 内不得用 exp 作变量名（exp 是内置函数，赋值=语法错，且 2>/dev/null 会把
# 语法错吞掉导致整段静默恒过——2026-10-08 实锤踩坑，selftest 有针对探针）。
# 故 awk 段不落 2>/dev/null，语法错会打到 stderr 被 ERR 捕获后判 FAIL。
scan_claims() {
    local doc="$1"
    awk -v mount="$MOUNT_ACTUAL" -v write="$WRITE_ACTUAL" -v read="$READ_ACTUAL" \
        -v adapt="$ADAPTER_ACTUAL" -v eng="$ADAPTER_ENGINE" -v outer="$ADAPTER_OUTER" \
        -v crate="$CRATE_ACTUAL" -v doc="$doc" '
        {
            line = $0
            # ── 挂载点声称：N 个?挂载点（限定词：写路径→write / 读路径→read / 无→mount）──
            s = line
            while (match(s, /(^|[^A-Za-z0-9_])(写路径 |读路径 )?[0-9]+ 个?挂载点/)) {
                m = substr(s, RSTART, RLENGTH)
                n = m; sub(/^[^0-9]*/, "", n); sub(/ .*/, "", n)
                want = mount
                if (m ~ /写路径/) want = write
                else if (m ~ /读路径/) want = read
                if (n + 0 != want + 0) printf "%s: 挂载点声称 %s，代码事实 %s\n", doc, n, want
                s = substr(s, RSTART + RLENGTH)
            }
            # ── 适配器声称：仅查含适配器/impl PksHook 语境的 N 个（限定词分类）──
            # 限定词紧邻判定：N 前最近 8 个字符含 "engine 侧/内/adapters" → engine 计数；
            # 含 "engine 外" → outer；"全仓/合计" 或无限定词 → 全仓。pre 正则用宽松窗口
            # （backtick/全角会打断 [^。\n] 窄窗——AGENTS:37/arch:342 实测踩坑）。
            if (line ~ /适配器|impl PksHook/) {
                s = line
                consumed = 0   # 已消费字符数（RSTART 相对 s，pre 相对 line 需加回）
                while (match(s, /(^|[^A-Za-z0-9_])[0-9]+ 个/)) {
                    m = substr(s, RSTART, RLENGTH)
                    n = m; gsub(/[^0-9]/, "", n)
                    pre = substr(line, 1, RSTART - 1 + consumed)
                    consumed = consumed + RSTART - 1 + RLENGTH
                    tail = substr(pre, length(pre) - 39)
                    want = adapt
                    if (tail ~ /engine 外/) want = outer
                    else if (tail ~ /engine 侧|engine adapters|engine 内|hooks\/adapters/) want = eng
                    if (n + 0 != want + 0) printf "%s: 适配器声称 %s，代码事实 %s\n", doc, n, want
                    s = substr(s, RSTART + RLENGTH)
                }
            }
            # ── crate 数声称：仅 "现 N" 当前状态形态（引述历史 "现 29"/"复现 121" 不算：
            # 前边界排除引号/中文动词，接受 **现 31** 粗体与裸 现N）──
            s = line
            while (match(s, /(^|[^A-Za-z0-9_"])[^"：]{0,4}现 [*]{0,2}[0-9]+[*]{0,2}/)) {
                m = substr(s, RSTART, RLENGTH)
                if (m ~ /复现|再现|体现|实现|呈现|现场/) { s = substr(s, RSTART + RLENGTH); continue }
                n = m; gsub(/[^0-9]/, "", n)
                if (n + 0 != crate + 0) printf "%s: crate 数声称 %s，代码事实 %s\n", doc, n, crate
                s = substr(s, RSTART + RLENGTH)
            }
        }
    ' "$doc"
}

# awk 段必须语法健康：先拿已知样本跑一遍，产出非空即证明扫描器活着（恒空=可疑）
CLAIMS_SELFTEST="$(printf 'trait（99 挂载点）\n全仓 99 个生产 impl PksHook\n现 99\n' | scan_claims /dev/stdin)"
if [ "$(echo "$CLAIMS_SELFTEST" | grep -c .)" -lt 3 ]; then
    echo "[SELFCHECK-FAIL] 计数声称扫描器失灵（注入 99/99/99 应产出 3 条举报，实得 $(echo "$CLAIMS_SELFTEST" | grep -c .)）"
    echo "  排查：awk 语法错被吞（exp 保留字/引号嵌套）；去掉 2>/dev/null 跑一遍看 stderr"
    exit 2
fi

for doc in AGENTS.md docs/architecture.md docs/roadmap.md; do
    [ -e "$doc" ] || continue
    scan_claims "$doc"
done > "$OUT" || true

N=$(grep -c . "$OUT" || true)
if [ "$N" -gt 0 ]; then
    count_fail "$(cat "$OUT" | head -5)"
fi

echo "[OK] 文档源码引用 + 计数声称扫描通过（挂载点 ${MOUNT_ACTUAL}（写 ${WRITE_ACTUAL}+读 ${READ_ACTUAL}）/ 适配器 ${ADAPTER_ACTUAL}（engine ${ADAPTER_ENGINE}+外 ${ADAPTER_OUTER}）/ crate ${CRATE_ACTUAL}，均与活文档声称一致）。"
