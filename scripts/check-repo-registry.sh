#!/usr/bin/env bash
# check-repo-registry.sh — 仓库登记册一致性门禁（三段：版本一致性 / plan 索引 / crate 职责表）
#
# 动机（2026-10-08 项目健康度清查）：plan 编号驱动 + 31 crate + AI 高频协作的形态下，
# "新增 plan 忘登记 / 新增 crate 忘挂职责表 / crate 版本悄悄漂移"三类漂移都是无声发生的。
# 本脚本把三份登记册与仓库事实对拍，漂移即红：
#   段1 版本一致性：crates/* 与 plugins/* 的 version vs 根 Cargo.toml（豁免走 registry-exempts.txt）
#   段2 plan 索引：docs/plans/plan*.md ↔ docs/plan-index.md 双向对账
#      （正向：文件必须登记；反向：登记的文件必须存在；done 必须有提交/crate 证据；状态词表合法）
#   段3 crate 职责：crates/* 与 plugins/* ↔ docs/crate-responsibilities.md 双向对账
#
# 豁免文件 docs/registry-exempts.txt：每行 `TYPE:key # 理由`（理由必填，缺理由=格式错被举报）。
# TYPE ∈ VERSION / PLAN / CRATE。不再需要的豁免删行——门禁会举报"登记了却没用上"的僵尸豁免。
#
# selfcheck：每次真实扫描前先注入 6 类漂移的 fixture 自证（抓不全 = SELFCHECK-FAIL exit 2，
# 先怀疑环境不是文档/代码问题——与 check-doc-links.sh 同纪律）。
#
# 用法：bash scripts/check-repo-registry.sh
#   exit 0 全绿 / 1 有登记漂移 / 2 selfcheck 失败（环境问题）
# 纯 bash/awk/sed，无外部依赖，Windows Git Bash 与 ubuntu-latest 同语义。

set -uo pipefail
SCRIPT_PATH="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
if [ "${1:-}" = "--fixture-root" ]; then ROOT="$(cd "$2" && pwd)"; fi
cd "$ROOT"

EXEMPT_FILE="docs/registry-exempts.txt"
PLAN_DIR="docs/plans"
PLAN_INDEX="docs/plan-index.md"
CRATE_DOC="docs/crate-responsibilities.md"

TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
REPORT="$TMP/report.txt"
: > "$REPORT"
reg() { echo "$1" >> "$REPORT"; }

# ───────────────── 豁免清单加载（理由必填） ─────────────────
declare -A EXEMPT
declare -A EXEMPT_USED
if [ -f "$EXEMPT_FILE" ]; then
  while IFS= read -r line || [ -n "$line" ]; do
    # Windows CRLF 兼容（2026-10-09 杀虫）：CRLF 文件的"空行"实为 "\r"，
    # 不剥 CR 会被 '' 分支漏掉、落进"缺理由"误报（REG-EXEMPT-FORMAT 假阳性
    # 曾阻断合法提交）。豁免清单由多人多编辑器维护，CRLF 必然出现。
    line="${line%$'\r'}"
    case "$line" in ''|\#*) continue ;; esac
    key="${line%% #*}"
    case "$line" in
      *" # "*)
        reason="${line#* # }"
        if [ -z "$reason" ]; then
          reg "REG-EXEMPT-FORMAT: 豁免行理由为空 → $line"
        else
          EXEMPT["$key"]="$reason"
        fi
        ;;
      *)
        reg "REG-EXEMPT-FORMAT: 豁免行缺 ' # 理由' 注释 → $line"
        ;;
    esac
  done < "$EXEMPT_FILE"
fi
exempted() { [ -n "${EXEMPT[$1]:-}" ]; }
mark_used() { [ -n "${EXEMPT[$1]:-}" ] && EXEMPT_USED["$1"]=1; return 0; }

# ───────────────── 段1：crate 版本一致性 ─────────────────
ROOT_VER="$(grep -m1 '^version' Cargo.toml | sed 's/.*"\(.*\)"/\1/')"
if [ -z "$ROOT_VER" ]; then
  reg "REG-VERSION-ROOT: 根 Cargo.toml 读不到 version 基准"
fi

for toml in crates/*/Cargo.toml plugins/*/Cargo.toml; do
  [ -f "$toml" ] || continue
  crate="$(basename "$(dirname "$toml")")"
  mark_used "VERSION:$crate"
  ver="$(grep -m1 '^version' "$toml" | sed 's/.*"\(.*\)"/\1/')"
  if [ "$ver" != "$ROOT_VER" ] && ! exempted "VERSION:$crate"; then
    reg "REG-VERSION-DRIFT: $crate version=$ver ≠ workspace $ROOT_VER（对齐，或到 $EXEMPT_FILE 登记豁免+理由）"
  fi
done

# 新 crate 忘挂 workspace 对账：crates/*、plugins/* 目录必须出现在 members（fuzz 类 exclude 除外）
MEMBERS_BLOCK="$(sed -n '/^members *= *\[/,/\]/p' Cargo.toml)"
for d in crates/*/ plugins/*/; do
  [ -f "$d/Cargo.toml" ] || continue
  crate="$(basename "$d")"
  case "$MEMBERS_BLOCK" in
    *"$crate"*) ;;
    *) reg "REG-WS-MEMBER: crates/plugins 目录 $crate 存在 Cargo.toml 但不在根 [workspace].members" ;;
  esac
done

# ───────────────── 段2：plan 索引双向对账 ─────────────────
if [ ! -f "$PLAN_INDEX" ]; then
  reg "REG-PLAN-INDEX-MISSING: $PLAN_INDEX 不存在"
fi
if [ -f "$PLAN_INDEX" ]; then
  # 正向：plan 文件必须有登记行；登记行状态词表合法；done 必须带证据
  for f in "$PLAN_DIR"/plan*.md; do
    [ -f "$f" ] || continue
    name="$(basename "$f")"
    mark_used "PLAN:$name"
    row="$(grep -F "| $name |" "$PLAN_INDEX" | head -1)"
    if [ -z "$row" ]; then
      reg "REG-PLAN-NOINDEX: $name 未登记进 $PLAN_INDEX"
      continue
    fi
    status="$(printf '%s' "$row" | awk -F'|' '{gsub(/[ \t]/,"",$4); print $4}')"
    evidence="$(printf '%s' "$row" | awk -F'|' '{gsub(/[ \t]/,"",$5); print $5}')"
    case "$status" in
      done|in-progress|planned|dropped) ;;
      *)
        reg "REG-PLAN-STATUS: $name 状态词 '$status' 不在词表（done/in-progress/planned/dropped）"
        ;;
    esac
    if [ "$status" = "done" ]; then
      if printf '%s' "$evidence" | grep -qE '^[0-9a-f]{7,40}$'; then
        :
      elif printf '%s' "$evidence" | grep -qE '^crate:[a-zA-Z0-9_-]+$'; then
        :
      else
        reg "REG-DONE-NOEVIDENCE: $name 状态 done 但提交/crate 列无证据（须 7+ 位 commit hash 或 crate:名，勿写 '-'）"
      fi
    fi
  done
  # 反向：索引登记的 plan 文件必须真实存在
  while IFS= read -r name; do
    [ -n "$name" ] || continue
    if [ ! -f "$PLAN_DIR/$name" ]; then
      reg "REG-PLAN-GHOST: $PLAN_INDEX 登记的 $name 在 $PLAN_DIR 不存在（删行或补文件）"
    fi
  done < <(grep -oE '\| plan[A-Za-z0-9._-]+\.md' "$PLAN_INDEX" | tr -d '| ')
fi

# ───────────────── 段3：crate 职责表双向对账 ─────────────────
if [ ! -f "$CRATE_DOC" ]; then
  reg "REG-CRATE-DOC-MISSING: $CRATE_DOC 不存在"
fi
if [ -f "$CRATE_DOC" ]; then
  for d in crates/*/ plugins/*/; do
    [ -f "$d/Cargo.toml" ] || continue
    crate="$(basename "$d")"
    mark_used "CRATE:$crate"
    grep -qF "| $crate |" "$CRATE_DOC" || \
      reg "REG-CRATE-NOINDEX: $crate 未登记进 $CRATE_DOC（写不出一句职责 = 该考虑合并）"
  done
  # 反向：职责表登记的 crate 必须有目录（跳过表头行）
  while IFS= read -r crate; do
    [ -n "$crate" ] || continue
    [ "$crate" = "crate" ] && continue   # 表头
    if [ ! -d "crates/$crate" ] && [ ! -d "plugins/$crate" ]; then
      reg "REG-CRATE-GHOST: $CRATE_DOC 登记的 $crate 无对应 crates/ 或 plugins/ 目录"
    fi
  done < <(grep -oE '^\| [a-z][a-zA-Z0-9_-]* ' "$CRATE_DOC" | sed 's/^| //;s/ $//')
fi

# ───────────────── 僵尸豁免（登记了却没匹配到任何实体） ─────────────────
for key in "${!EXEMPT[@]}"; do
  if [ -z "${EXEMPT_USED[$key]:-}" ]; then
    reg "REG-EXEMPT-UNUSED: 豁免 '$key' 未匹配到任何实体（实体已删/已改名 → 删豁免行）"
  fi
done

# ───────────────── selfcheck：注入 6 类漂移自证 ─────────────────
# 主模式（未传 --fixture-root）时先跑一遍 fixture 子进程，抓不全 6 类即 SELFCHECK-FAIL。
if [ "${1:-}" != "--fixture-root" ]; then
  FIX="$(mktemp -d)"
  mkdir -p "$FIX/crates/a" "$FIX/crates/b" "$FIX/crates/c" "$FIX/docs/plans"
  cat > "$FIX/Cargo.toml" <<'EOF'
[package]
name = "fixture"
version = "1.0.0"

[workspace]
members = ["crates/a", "crates/b", "crates/c"]
exclude = []
EOF
  printf '[package]\nname = "a"\nversion = "1.0.0"\n' > "$FIX/crates/a/Cargo.toml"
  printf '[package]\nname = "b"\nversion = "9.9.9"\n' > "$FIX/crates/b/Cargo.toml"   # 漂移
  printf '[package]\nname = "c"\nversion = "0.1.0"\n' > "$FIX/crates/c/Cargo.toml"   # 豁免
  : > "$FIX/docs/plans/plan1.md"
  : > "$FIX/docs/plans/plan3.md"
  cat > "$FIX/docs/plan-index.md" <<'EOF'
| 文件 | 标题 | 状态 | 提交/crate | 备注 |
|---|---|---|---|---|
| plan1.md | t1 | done | - | done 无证据 |
| plan2.md | t2 | planned | - | 幽灵文件 |
EOF
  cat > "$FIX/docs/crate-responsibilities.md" <<'EOF'
| crate | 职责 |
|---|---|
| a | 测试 |
| d | 幽灵 crate |
EOF
  printf 'VERSION:c # fixture 豁免\n' > "$FIX/docs/registry-exempts.txt"
  out="$(bash "$SCRIPT_PATH" --fixture-root "$FIX" 2>&1)"
  rc=$?
  fail=0
  for code in REG-VERSION-DRIFT REG-PLAN-NOINDEX REG-PLAN-GHOST REG-DONE-NOEVIDENCE REG-CRATE-NOINDEX REG-CRATE-GHOST; do
    if ! printf '%s' "$out" | grep -q "$code"; then
      echo "SELFCHECK-FAIL: 注入的 $code 未被抓出（扫描器失效，先查环境再查文档）"
      fail=1
    fi
  done
  if [ "$rc" -ne 1 ]; then
    echo "SELFCHECK-FAIL: fixture 注入 6 类漂移但退出码=$rc（期望 1）"
    fail=1
  fi
  rm -rf "$FIX"
  if [ "$fail" -ne 0 ]; then exit 2; fi
  echo "[SELFCHECK] 注入 6 类漂移（版本漂移/plan 缺登记/plan 幽灵/done 无证据/crate 缺职责/crate 幽灵）全部抓出"
fi

# ───────────────── 汇总裁决 ─────────────────
n="$(wc -l < "$REPORT")"
if [ "$n" -gt 0 ]; then
  echo "── 仓库登记册漂移 $n 条 ──"
  cat "$REPORT"
  echo ""
  echo "[FAIL] repo-registry：$n 条登记漂移（修复或到 $EXEMPT_FILE 登记豁免+理由）"
  exit 1
fi
echo "[OK] repo-registry 三段全绿：版本一致 / plan 索引闭合 / crate 职责表闭合"
exit 0
