#!/usr/bin/env bash
# dep_map.sh — PKS-DB src/ 模块依赖测绘（纯 grep/awk，零 cargo，只读源码）
#
# 用途：Plan 34（workspace 拆分）的数据源。输出一份 markdown 报告：
#   ① 顶层模块依赖矩阵（生产边 / 测试边分开）
#   ② 生产环清单（计算得出，并与 13 对已知环核对）
#   ③ storage 子域矩阵（子目录 × 子目录 / 子目录 × 外部模块）
#   ④ item 级引用（每模块 top 完整路径）
#   ⑤ pub(crate) 分模块计数（拆 crate 后需升 pub 的漏洞面）
#   ⑥ 悬案裁定数据（columnar_store / planner / storage 顶层散装 / duckdb /
#      crypto_guard / agent_memory 同名双处）
#   ⑦ 伪装测试文件挂载核查（单数 _test.rs / debug_* 是否真在 #[cfg(test)] 下）
#   ⑧ rename map 初稿（round*/bughunt* → 去前缀建议名 → 目标 crate）
#
# 口径与局限（读报告前必看）：
#   - 测试边按文件名判定（*_tests.rs）；生产文件内的 inline #[cfg(test)] 块
#     无法用文件名区分，会计入生产边（已知 13 环均经人工核验过 cfg(test) 挂载）。
#   - 只跟踪 `crate::<path>` 显式路径；`super::` 与 use 重导出链不跟踪。
#   - `crate::PksDb` 这类根重导出项（首段大写）归入 (根重导出) 虚拟目标。
#
# 用法：bash scripts/dep_map.sh [输出路径]   # 默认 docs/reports/dep_map_report.md
set -uo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
OUT="${1:-docs/reports/dep_map_report.md}"
mkdir -p "$(dirname "$OUT")"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

echo "dep_map: 扫描 src/ ..." >&2

# ───────────────── 基础扫描：全量 crate:: 引用（最多 4 段路径）→ 边表/子域边表/item 表 ─────────────────
grep -rnoE 'crate::[a-zA-Z_0-9]+(::[a-zA-Z_0-9]+){0,3}' src --include='*.rs' 2>/dev/null \
| awk -v outdir="$TMP" '
  {
    # 行格式 path:lineno:crate::a::b::c —— token 内部也含 ":",不能用 -F: 整体切
    i1=index($0,":"); path=substr($0,1,i1-1); rest=substr($0,i1+1);
    i2=index(rest,":"); token=substr(rest,i2+1);
    sub(/^src\//,"",path);
    n=split(path,p,"/");
    owner=p[1]; sub(/\.rs$/,"",owner);
    if (n==1 && path ~ /_tests\.rs$/) owner="root_tests"  # 顶层散测试文件(engine_tests.rs 等)；error.rs/ffi.rs 等保留本名
    subdir="";
    if (owner=="storage") { subdir=(n>=3)?p[2]:"(top)" }
    ist=(path ~ /_tests\.rs$/)?1:0;
    m=split(token,s,"::");                 # s[1]="crate"
    t1=s[2];
    if (t1 ~ /^[A-Z]/) t1="(根重导出)";    # crate::PksDb 等根 pub use 项
    t2=(m>=3)?s[3]:"";
    if (t1!=owner) {
      if (ist) tst[owner SUBSEP t1]++; else prod[owner SUBSEP t1]++;
      if (owner=="storage") {
        dst=(t1=="storage" && t2!="")?("storage::" t2):t1;
        if (dst != "storage::" subdir) { if (ist) tsts[subdir SUBSEP dst]++; else prods[subdir SUBSEP dst]++ }
      }
    }
    full[owner SUBSEP token SUBSEP ist]++;
  }
  END {
    for (k in prod) { split(k,a,SUBSEP); print a[1], a[2], prod[k], "prod" > outdir "/edges.txt" }
    for (k in tst)  { split(k,a,SUBSEP); print a[1], a[2], tst[k],  "test" > outdir "/edges.txt" }
    for (k in prods){ split(k,a,SUBSEP); print a[1], a[2], prods[k],"prod" > outdir "/subedges.txt" }
    for (k in tsts) { split(k,a,SUBSEP); print a[1], a[2], tsts[k], "test" > outdir "/subedges.txt" }
    for (k in full) { split(k,a,SUBSEP); print a[1], a[2], a[3], full[k] > outdir "/items.txt" }
  }'

[ -s "$TMP/edges.txt" ] || { echo "dep_map: 扫描失败（edges 为空）" >&2; exit 1; }

# ───────────────── pub(crate) 分模块计数 ─────────────────
grep -rn 'pub(crate)' src --include='*.rs' 2>/dev/null \
| awk -F: -v outdir="$TMP" '
  {
    path=$1; sub(/^src\//,"",path);
    n=split(path,p,"/"); owner=p[1]; sub(/\.rs$/,"",owner);
    if (n==1 && path ~ /_tests\.rs$/) owner="root_tests";
    key=(owner=="storage")?((n>=3)?("storage/" p[2]):"storage/(top)"):owner;
    ist=(path ~ /_tests\.rs$/)?1:0;
    if (ist) t[key]++; else pr[key]++;
  }
  END { for (k in pr) print k, pr[k], t[k]+0 > outdir "/pubcrate.txt" }'

# ───────────────── 报告输出 ─────────────────
{
echo "# PKS-DB 模块依赖测绘报告（dep_map）"
echo
echo "- 生成：$(date '+%Y-%m-%d %H:%M:%S')，由 \`scripts/dep_map.sh\` 自动产出（纯 grep，零 cargo）"
echo "- 用途：Plan 34 workspace 拆分的数据源；口径与局限见脚本头注释"
echo "- 判定：**生产边** = 非 \`*_tests.rs\` 文件中的 \`crate::<mod>::\` 引用；**测试边** = \`*_tests.rs\` 文件"
echo

# ── ① 顶层模块依赖矩阵 ──
echo "## ① 顶层模块依赖矩阵（格式：\`目标\`(生产数/测试数)，按生产数降序，每模块 top 14）"
echo
MODULES=$(awk '{print $1}' "$TMP/edges.txt" | sort -u)
for m in $MODULES; do
  echo "**$m** →"
  awk -v m="$m" '$1==m { if ($4=="prod") p[$2]=$3; else t[$2]=$3 }
    END { for (k in p) print p[k]+0, k, t[k]+0 }' "$TMP/edges.txt" | sort -rn | head -14 \
    | awk '{printf "  \`%s\`(%d/%d)  \n", $2, $1, $3}'
  echo
done

# ── ② 生产环清单 ──
echo "## ② 生产环清单（A→B 且 B→A 双向生产边；与 Plan34 已知 13 环核对）"
echo
echo '```'
awk '$4=="prod" {print $1"->"$2}' "$TMP/edges.txt" | sort -u | awk -F'->' '
    { a[$1 SUBSEP $2]=1 }
    END {
      n=0
      for (k in a) {
        split(k,x,SUBSEP); A=x[1]; B=x[2];
        if (A<B && a[B SUBSEP A]) { n++; printf "  环#%02d  %s ↔ %s\n", n, A, B }
      }
      printf "  合计生产环配对：%d\n", n
    }'
echo '```'
echo
echo "已知 13 环机器复算（生产边计数 双向）："
for pair in "error:storage" "storage:entity" "storage:crypto" "storage:protocol" "storage:distributed" "engine:executor" "engine:auth" "engine:datafusion" "datafusion:sql_compat" "hooks:distributed" "storage:plugin" "storage:config" "storage:cache"; do
  a="${pair%%:*}"; b="${pair##*:}"
  pa=$(awk -v a="$a" -v b="$b" '$1==a&&$2==b&&$4=="prod"{s+=$3} END{print s+0}' "$TMP/edges.txt")
  pb=$(awk -v a="$a" -v b="$b" '$1==b&&$2==a&&$4=="prod"{s+=$3} END{print s+0}' "$TMP/edges.txt")
  if [ "$pa" -gt 0 ] && [ "$pb" -gt 0 ]; then mark="✓ 双向 ($pa/$pb)"; else mark="单向或零 ($pa/$pb)"; fi
  echo "  - $a ↔ $b：$mark"
done

# ── ③ storage 子域矩阵 ──
echo
echo "## ③ storage 子域矩阵（源=storage/<sub>，格式：\`目标\`(生产/测试)，生产数降序 top 10）"
echo
SUBS=$(awk '$1!="(top)"{print $1}' "$TMP/subedges.txt" | sort -u)
for s in $SUBS; do
  echo "**storage/$s** →"
  awk -v m="$s" '$1==m { if ($4=="prod") p[$2]=$3; else t[$2]=$3 }
    END { for (k in p) print p[k]+0, k, t[k]+0 }' "$TMP/subedges.txt" | sort -rn | head -10 \
    | awk '{printf "  \`%s\`(%d/%d)  \n", $2, $1, $3}'
  echo
done
echo "**storage/(顶层散装)** →"
awk '$1=="(top)" { if ($4=="prod") p[$2]=$3; else t[$2]=$3 }
  END { for (k in p) print p[k]+0, k, t[k]+0 }' "$TMP/subedges.txt" | sort -rn | head -16 \
  | awk '{printf "  \`%s\`(%d/%d)  \n", $2, $1, $3}'
echo

# ── ④ item 级引用（每模块 top 12 完整路径，仅生产） ──
echo "## ④ item 级引用（每模块生产 top 12 完整路径）"
echo
MODS2=$(awk '$3=="0"{print $1}' "$TMP/items.txt" | sort -u)
for m in $MODS2; do
  echo "**$m** →"
  awk -v m="$m" '$1==m && $3=="0" {print $4+0, $2}' "$TMP/items.txt" | sort -rn | head -12 \
    | awk '{printf "  \`%s\` ×%d  \n", $2, $1}'
  echo
done

# ── ⑤ pub(crate) 计数 ──
echo "## ⑤ pub(crate) 分模块计数（生产/测试）——拆 crate 后需升 pub 的机械改动面"
echo
echo "| 模块 | 生产 | 测试 |"
echo "|:---|---:|---:|"
sort -k2,2rn "$TMP/pubcrate.txt" | awk '{printf "| `%s` | %d | %d |\n", $1, $2, $3}'
PC_TOTAL=$(awk '{s+=$2} END{print s+0}' "$TMP/pubcrate.txt")
echo
echo "生产 pub(crate) 合计：**$PC_TOTAL 处**"
echo

# ── ⑥ 悬案裁定数据 ──
echo "## ⑥ 悬案裁定数据"
echo
echo "### 6.1 columnar_store（疑 executor 域内存格式）"
echo "外部引用者（生产，按模块汇总）："
grep -rn 'crate::storage::columnar_store' src --include='*.rs' 2>/dev/null | grep -v '_tests\.rs' \
  | awk -F: '{path=$1; sub(/^src\//,"",path); split(path,p,"/"); print "  " p[1]}' | sort | uniq -c | sort -rn
echo "测试引用数：$(grep -rn 'crate::storage::columnar_store' src --include='*.rs' 2>/dev/null | grep -c '_tests\.rs')"
echo "columnar_store 自身出边（→谁）："
awk '$1=="columnar_store" && $4=="prod"' "$TMP/subedges.txt" | sort -k3,3rn | head -8 | awk '{printf "  `%s`(%d)  \n", $2, $3}'
echo
echo "### 6.2 planner（疑 executor 域）"
echo "外部引用者（生产，按模块汇总）："
grep -rn 'crate::storage::planner' src --include='*.rs' 2>/dev/null | grep -v '_tests\.rs' \
  | awk -F: '{path=$1; sub(/^src\//,"",path); split(path,p,"/"); print "  " p[1]}' | sort | uniq -c | sort -rn
echo "planner 自身出边（→谁）："
awk '$1=="planner" && $4=="prod"' "$TMP/subedges.txt" | sort -k3,3rn | head -8 | awk '{printf "  `%s`(%d)  \n", $2, $3}'
echo
echo "### 6.3 storage 顶层散装生产文件（逐文件：行数 + 跨域引用）"
echo "| 文件 | 行数 | 引用 executor/engine/protocol/datafusion/mcp/hooks |"
echo "|:---|---:|:---|"
find src/storage -maxdepth 1 -name '*.rs' ! -name '*_tests.rs' | sort | while read -r f; do
  lines=$(wc -l < "$f")
  refs=$(grep -oE 'crate::(executor|engine|protocol|datafusion|mcp|hooks)[a-z_]*' "$f" 2>/dev/null | sort | uniq -c | sed 's/ *//' | tr '\n' ' ')
  echo "| \`$(basename "$f")\` | $lines | ${refs:--} |"
done
echo
echo "### 6.4 duckdb 使用点（src 内，生产）"
grep -rn 'duckdb' src --include='*.rs' 2>/dev/null | grep -v '_tests\.rs' | head -12 || echo "  （无）"
echo
echo "### 6.5 crypto_guard 归属"
echo "外部引用者（生产，按模块；storage/crypto_guard 自身除外）："
grep -rn 'crypto_guard' src --include='*.rs' 2>/dev/null | grep -v '_tests\.rs' | grep -v '^src/storage/crypto_guard/' \
  | awk -F: '{path=$1; sub(/^src\//,"",path); split(path,p,"/"); print "  " p[1]}' | sort | uniq -c | sort -rn
echo
echo "### 6.6 agent_memory 同名双处"
echo "- src/storage/agent_memory.rs 头部："
head -8 src/storage/agent_memory.rs 2>/dev/null | sed 's/^/    /'
echo "- src/executor/agent_memory.rs 头部："
head -8 src/executor/agent_memory.rs 2>/dev/null | sed 's/^/    /'
echo "- 引用 crate::storage::agent_memory（生产）："
grep -rn 'crate::storage::agent_memory' src --include='*.rs' 2>/dev/null | grep -v '_tests\.rs' | head -6 || echo "  （无）"
echo "- 引用 crate::executor::agent_memory（生产）："
grep -rn 'crate::executor::agent_memory' src --include='*.rs' 2>/dev/null | grep -v '_tests\.rs' | head -6 || echo "  （无）"
echo

# ── ⑦ 伪装测试文件挂载核查 ──
echo "## ⑦ 伪装测试文件挂载核查"
echo
echo "| 文件 | 行数 | mod 挂载处 | 判定 |"
echo "|:---|---:|:---|:---|"
find src \( -name '*_test.rs' ! -name '*_tests.rs' \) -o -name 'debug*.rs' -o -name 'golden_test.rs' -o -name 'test_helpers.rs' 2>/dev/null | grep -v '^src/bin/' | sort -u | while read -r f; do
  stem=$(basename "$f" .rs)
  lines=$(wc -l < "$f")
  mount=$(grep -rn "mod $stem" src --include='mod.rs' 2>/dev/null | head -1)
  mountlib=$(grep -n "mod $stem" src/lib.rs 2>/dev/null | head -1)
  [ -z "$mount" ] && mount="$mountlib"
  if [ -z "$mount" ]; then
    # 最后一查：是否是 [[bin]]/[[test]]/[[bench]] 注册目标（如 sm3_sm4_perf_test）
    if grep -q "name = \"$stem\"" Cargo.toml 2>/dev/null; then
      echo "| \`$f\` | $lines | Cargo.toml 显式目标 | [[bin]] 注册 ✓ |"
    else
      echo "| \`$f\` | $lines | - | **未挂载（死代码嫌疑）** |"
    fi
  else
    mountfile=$(echo "$mount" | cut -d: -f1)
    mountloc=$(echo "$mount" | awk -F: '{print $1":"$2}')
    if grep -B3 "mod $stem;" "$mountfile" 2>/dev/null | grep -q 'cfg(test)'; then verdict="cfg(test) ✓"; else verdict="**生产挂载**"; fi
    echo "| \`$f\` | $lines | $mountloc | $verdict |"
  fi
done
echo

# ── ⑧ rename map 初稿 ──
echo "## ⑧ rename map 初稿（round*/bughunt* → 建议名 → 目标 crate；S3/S6 按引用复核后定稿）"
echo
echo "| 现路径 | 建议新名 | 目标 crate |"
echo "|:---|:---|:---|"
find src tests \( -name 'round*' -o -name 'bughunt*' \) 2>/dev/null | sort | while read -r f; do
  base=$(basename "$f")
  new=$(echo "$base" | sed -E 's/^(round|bughunt)[0-9]+_//; s/_boundary//')
  owner=$(echo "$f" | awk -F/ '{if ($1=="tests") print "tests"; else print $2}')
  case "$owner" in
    storage) tc="pks-storage 域（子域按引用复核）";;
    executor|cache|execution) tc="pks-executor";;
    engine) tc="pks-engine";;
    protocol) tc="pks-protocol";;
    distributed) tc="pks-distributed";;
    auth) tc="pks-auth";;
    mcp) tc="pks-mcp";;
    cli|bin) tc="facade";;
    tests) tc="facade tests/ 或随域";;
    *) tc="$owner";;
  esac
  echo "| \`$f\` | \`$new\` | $tc |"
done
RM_COUNT=$(find src tests \( -name 'round*' -o -name 'bughunt*' \) 2>/dev/null | wc -l)
echo
echo "合计待改名：$RM_COUNT 个文件"
echo
echo "---"
echo "报告完。复跑：\`bash scripts/dep_map.sh\`。"
} > "$OUT"

echo "dep_map: 完成 → $OUT（$(wc -l < "$OUT") 行）" >&2
