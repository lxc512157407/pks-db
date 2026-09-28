#!/usr/bin/env bash
# 更大 bound 复验 runner（受版本控制，配套 ./*_deep.cfg）。
#
# 目的：对每个规约在比 CI 基线更大一档的状态空间上用 TLC 复验 Safety 不变量，
# 强化形式化证明（对照 README「局限与后续」）。本目录 *_deep.cfg 的放大幅度：
#   WALRecovery        LSNBound 3 -> 4
#   SITransaction     TidBound 4->5, TsBound 5->6
#   RaftMultiSlot     LogBound 2->3 (TermBound 保持 2，避免组合爆炸)
#   RaftSafety        TermBound 3->4, Values 3->4
#   Membership        Servers 4->5
#   LeaderLease       LeaseDuration 2->3, ElectionTimeout 3->4, TermBound 3->4
#   ElectionPreVote   Servers 3->4, TermBound 3->4
#
# 注意：RaftMultiSlot 在 LogBound=3 & TermBound=3 下状态空间爆炸（>2.7亿状态仍
# 未穷尽，属资源问题非安全违例），故采用「只升 LogBound」的克制放大。
#
# 用法：bash run_deep.sh            # 跑全部
#       bash run_deep.sh RaftSafety # 只跑单个
set -uo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# HERE = <root>/docs/formal-verification/deep-bounds  →  上 3 级到 repo root
ROOT="$(cd "$HERE/../../.." && pwd)"
SPEC_DIR="$ROOT/docs/formal-verification"
JAR="$ROOT/.tlaplus/bin/tla2tools.jar"
JAVA="$ROOT/.tlaplus/jdk/zulu17.68.203-ca-jdk17.0.20.1-win_x64/bin/java.exe"
export TMPDIR="$ROOT/.tlaplus/tmp"; mkdir -p "$TMPDIR"

run_one() {
  local name="$1"
  local tla="$SPEC_DIR/$name.tla" cfg="$HERE/${name}_deep.cfg"
  [ -f "$tla" ] && [ -f "$cfg" ] || { echo "[SKIP] $name (缺 $tla 或 $cfg)"; return; }
  local work out rc
  work="$(mktemp -d)"; cp "$tla" "$cfg" "$work/"
  echo "===== DEEP TLC: $name ====="
  out="$work/out.txt"
  if ( cd "$work" && timeout 540 "$JAVA" -Xmx4g -XX:+UseParallelGC -jar "$JAR" -workers auto -fp 128 -config "$(basename "$cfg")" "$name.tla" ) >"$out" 2>&1; then rc=0; else rc=$?; fi
  if [ $rc -eq 0 ] && grep -q "No error has been found" "$out"; then
    echo "  [PASS] $name : No error (deep bound)"
  else
    echo "  [FAIL] $name rc=$rc (timeout=资源问题非安全违例；否则见上方 is violated)"
    grep -E "Error|is violated|Finished in|distinct states" "$out" | head -5
  fi
  rm -rf "$work" 2>/dev/null || true
}

if [ $# -ge 1 ]; then run_one "$1"; else
  for c in "$HERE"/*_deep.cfg; do run_one "$(basename "$c" _deep.cfg)"; done
fi
