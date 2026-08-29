#!/usr/bin/env bash
# 全量 lib tests 分模块串行跑批（上线门 §全量测试项）
#
# 背景：根包全量 cargo test --lib 本机禁跑（1.1 万测试 fork 风暴历史卡死 +
# segfault 白屏）。本脚本按 crate 逐个串行（每 crate 独立进程天然隔离），
# --test-threads=2，失败不中断（收尾汇总红清单）——预存红逐个清偿用。
#
# 用法：bash scripts/run_lib_tests_staged.sh [crate ...]   # 默认全部成员
# 输出：逐 crate 过/败行 + 末尾红清单（空 = 全绿）

set -u
cd "$(dirname "$0")/.."
export CARGO_BUILD_JOBS=4

# 全部 workspace 成员（稳定序；根包 pks-db 最后——它最大且含已知预存红）
ALL_CRATES=$(cargo metadata --no-deps --format-version 1 2>/dev/null \
  | python -c "import json,sys; ms=json.load(sys.stdin)['packages']; \
print('\n'.join(sorted(p['name'] for p in ms if p['name']!='pks-db') + ['pks-db']))")

CRATES=${@:-$ALL_CRATES}
RED_LIST=()
TOTAL_PASS=0

for c in $CRATES; do
  c=$(echo "$c" | tr -d '\r')  # Windows python print 出 CRLF——剥回车防 cargo 报非法包名
  # 无 [lib] 段的纯 bin 包（如 scripts/gen_data）跳过：探测一次，报
  # "no library targets" 即跳（比解析 manifest 简单可靠）
  probe=$(cargo test -p "$c" --lib --no-run 2>&1 || true)
  if echo "$probe" | grep -q 'no library targets'; then
    echo "── $c ──（跳过：纯 bin 包无 --lib target）"
    continue
  fi
  echo "── $c ──────────────────────────────────"
  if out=$(cargo test -p "$c" --lib -- --test-threads=2 2>&1); then
    pass=$(echo "$out" | grep -oE '[0-9]+ passed' | head -1)
    TOTAL_PASS=$((TOTAL_PASS + ${pass%% *}))
    echo "  ✅ $pass"
  else
    RED_LIST+=("$c")
    # 完整错误现场落盘（编译错/环境错也会被看见，不只测试失败）
    echo "$out" > "logs/libtests_fail_${c}.log"
    echo "$out" | grep -E '^failures:|^test .* FAILED|test result:|^error' | head -12
    echo "  ❌ $c RED（详情 logs/libtests_fail_${c}.log）"
  fi
done

echo "════════════════════════════════════════"
if [ ${#RED_LIST[@]} -eq 0 ]; then
  echo "全绿（累计 ${TOTAL_PASS} passed）"
  exit 0
else
  echo "红清单（${#RED_LIST[@]} 个 crate）："
  printf '  - %s\n' "${RED_LIST[@]}"
  exit 1
fi
