#!/usr/bin/env bash
# 一键运行 PKS-DB 的 TLA+ 形式化验证（TLC model checker）。
#
# 机器无 Java 时自动下载 Azul Zulu JDK 17（cdn.azul.com，CN 网络可用）；
# tla2tools.jar 自动从 ghproxy.net（优先）/ GitHub release 下载。
# 已装 Java 则直接复用，无需下载。
#
# 用法：
#   bash scripts/run-tlaplus.sh                               # 跑全部（7 安全 + 5 负向）
#   bash scripts/run-tlaplus.sh RaftSafety                     # 只跑单个安全规约（大小写 = 模块名）
#   bash scripts/run-tlaplus.sh --negative Membership_buggy    # 只跑单个负向规约
#
# 退出码：任一安全规约出现违例/死锁/异常，或任一负向规约未按预期触发违例，则整体非 0（可被 CI 阻断）。
# CI（.github/workflows/formal-verification.yml）直接调用本脚本，保证本地与 CI 单一可信来源。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SPEC_DIR="$ROOT/docs/formal-verification"
CACHE="$ROOT/.tlaplus"
# 让 mktemp 落在 POSIX 路径下：Git Bash 的默认 TMPDIR 是 Windows 盘符路径，
# 会导致末尾 `rm -rf "$work"` 报 SAFE_DELETE_INVALID_PATH 并触发 set -e 提前退出。
export TMPDIR="$CACHE/tmp"
mkdir -p "$TMPDIR"
BIN="$CACHE/bin"
JAR="$BIN/tla2tools.jar"
JAVA_BIN=""

# 1) 解析 / 自动下载 Java
if command -v java >/dev/null 2>&1; then
  JAVA_BIN="java"
else
  OS="$(uname -s)"
  case "$OS" in
    Linux)  JDK_URL="https://cdn.azul.com/zulu/bin/zulu17.68.203-ca-jdk17.0.20.1-linux_x64.tar.gz"; JDK_DIR="zulu17.68.203-ca-jdk17.0.20.1-linux_x64"; JDK_FILE="jdk.tar.gz" ;;
    Darwin) JDK_URL="https://cdn.azul.com/zulu/bin/zulu17.68.203-ca-jdk17.0.20.1-macosx_x64.tar.gz"; JDK_DIR="zulu17.68.203-ca-jdk17.0.20.1-macosx_x64"; JDK_FILE="jdk.tar.gz" ;;
    *)      JDK_URL="https://cdn.azul.com/zulu/bin/zulu17.68.203-ca-jdk17.0.20.1-win_x64.zip"; JDK_DIR="zulu17.68.203-ca-jdk17.0.20.1-win_x64"; JDK_FILE="jdk.zip" ;;
  esac
  JDK_PATH="$CACHE/jdk"
  if [ ! -x "$JDK_PATH/$JDK_DIR/bin/java" ] && [ ! -x "$JDK_PATH/$JDK_DIR/bin/java.exe" ]; then
    echo ":: 未检测到 java，下载 Zulu JDK 17 ..."
    mkdir -p "$JDK_PATH"
    curl -fsSL -o "$CACHE/$JDK_FILE" "$JDK_URL"
    if [[ "$JDK_FILE" == *.zip ]]; then
      unzip -q -o "$CACHE/$JDK_FILE" -d "$JDK_PATH"
    else
      tar -xzf "$CACHE/$JDK_FILE" -C "$JDK_PATH"
    fi
    rm -f "$CACHE/$JDK_FILE"
  fi
  if [ -x "$JDK_PATH/$JDK_DIR/bin/java" ]; then
    JAVA_BIN="$JDK_PATH/$JDK_DIR/bin/java"
  elif [ -x "$JDK_PATH/$JDK_DIR/bin/java.exe" ]; then
    JAVA_BIN="$JDK_PATH/$JDK_DIR/bin/java.exe"
  else
    echo "::error::JDK 解压后未找到 java" >&2; exit 1
  fi
fi

# 2) 下载 tla2tools.jar
if [ ! -f "$JAR" ]; then
  echo ":: 下载 tla2tools.jar ..."
  mkdir -p "$BIN"
  curl -fsSL -o "$JAR" "https://ghproxy.net/https://github.com/tlaplus/tlaplus/releases/download/v1.8.0/tla2tools.jar" \
    || curl -fsSL -o "$JAR" "https://github.com/tlaplus/tlaplus/releases/download/v1.8.0/tla2tools.jar"
fi

# 3) 安全规约：期望 TLC 返回 0，且输出含 “No error has been found”。
#    在临时目录跑，避免 TLC 写出的 Trace 文件污染 docs/formal-verification。
run_spec() {
  local name="$1"
  local tla="${name}.tla"
  local cfg="${name}.cfg"
  if [ ! -f "$SPEC_DIR/$tla" ] || [ ! -f "$SPEC_DIR/$cfg" ]; then
    echo "::error::缺少规范文件: $SPEC_DIR/$tla 或 $SPEC_DIR/$cfg" >&2; return 1
  fi
  local work out rc
  work="$(mktemp -d)"; out="$(mktemp)"
  cp "$SPEC_DIR/$tla" "$SPEC_DIR/$cfg" "$work/"
  echo "===== TLC: $name ====="
  # 用 if/else 捕获退出码，避免 set -e 在预期外的非 0 上直接中断（我们要自己给出诊断信息）。
  if ( cd "$work" && "$JAVA_BIN" -Xmx3g -XX:+UseParallelGC -jar "$JAR" -workers auto -fp 128 "$tla" ) >"$out" 2>&1; then
    rc=0
  else
    rc=$?
  fi
  cat "$out"
  rm -rf "$work" 2>/dev/null || true   # 临时目录仅做卫生清理；Windows 下 TLC 刚写的 trace 文件可能暂锁，忽略删除失败
  if [ $rc -eq 0 ] && grep -q "No error has been found" "$out"; then
    rm -f "$out"; return 0
  else
    echo "::error::安全规约未通过（未出现 'No error has been found'，可能抓到违例/死锁/解析错误）: $name" >&2
    rm -f "$out"; return 1
  fi
}

# 4) 负向规约：该规约“应当触发违例”（证明规约确实在盯这条铁律）。
#    必须真的看到 TLC 的 “is violated” 才算通过；否则配置写错不变量名 / 模块解析失败
#    也会退出非 0，会被误判为“抓到违例”。返回 0 = 按预期触发违例。
run_negative_spec() {
  local name="$1"
  local tla="${name}.tla"
  local cfg="${name}.cfg"
  if [ ! -f "$SPEC_DIR/$tla" ] || [ ! -f "$SPEC_DIR/$cfg" ]; then
    echo "::error::缺少规范文件: $SPEC_DIR/$tla 或 $SPEC_DIR/$cfg" >&2; return 1
  fi
  local work out rc
  work="$(mktemp -d)"; out="$(mktemp)"
  cp "$SPEC_DIR/$tla" "$SPEC_DIR/$cfg" "$work/"
  echo "===== TLC (负向, 期望违例): $name ====="
  if ( cd "$work" && "$JAVA_BIN" -Xmx3g -XX:+UseParallelGC -jar "$JAR" -workers auto -fp 128 "$tla" ) >"$out" 2>&1; then
    rc=0
  else
    rc=$?
  fi
  cat "$out"
  rm -rf "$work" 2>/dev/null || true
  if [ $rc -ne 0 ] && grep -q "is violated" "$out"; then
    echo ":: 负向测试按预期触发违例（规约敏感性 OK）"
    rm -f "$out"; return 0
  elif [ $rc -ne 0 ]; then
    echo "::error::负向测试退出非 0 但未见不变量违例（疑为规约/配置错误，而非预期违例）: $name" >&2
    rm -f "$out"; return 1
  else
    echo "::error::负向测试未触发违例，规约可能已失效: $name" >&2
    rm -f "$out"; return 1
  fi
}

# 安全规约（期望 No error）：Raft 选举/复制/日志匹配、Lease 读、单步成员变更、WAL 持久性、SI 提交、Pre-Vote 选举
#   WALRecovery_live 是 WALRecovery 的 Liveness（进度性）补强版：除原有 Safety 铁律外，用强公平性
#   SF_ 在 Flush/Commit/Apply 上证明“已写入日志终将被提交（不会永久饿死）”。其 cfg 含 PROPERTY
#   WALLiveNoStarve，TLC 自动检查该时序属性；通过时同样输出 "No error has been found"。
#   RaftMultiSlot_live 是 RaftMultiSlot 的 Liveness（进度性）补强版：在“可靠时序假设”（扰动预算 + 至多一个
#   候选 + 日志不少于任何节点）下，用强公平性证明 RaftLeaderLive（不会永久无主）与 RaftTermination
#   （写入终被提交）。详见该文件头顶注释与 README；通过时同样输出 "No error has been found"。
ALL_SAFE=(RaftSafety RaftMultiSlot RaftMultiSlot_live LeaderLease Membership WALRecovery WALRecovery_live SITransaction ElectionPreVote)
# 负向规约（期望违例）：放宽关键约束，证明规约敏感性。
#   ElectionPreVote_nocontact_buggy 额外是「pre_vote 条件3(a) 缺失」的模型——
#   回退该门禁的实现会被它精确写照（违反 NoDisruptionWhenLeaderHealthy）。
ALL_NEGATIVE=(Membership_buggy WALRecovery_buggy SITransaction_buggy ElectionPreVote_buggy ElectionPreVote_nocontact_buggy)

if [ $# -ge 1 ]; then
  if [ "$1" = "--negative" ]; then
    shift
    run_negative_spec "$1"
  else
    run_spec "$1"
  fi
else
  for s in "${ALL_SAFE[@]}"; do run_spec "$s"; done
  for n in "${ALL_NEGATIVE[@]}"; do run_negative_spec "$n"; done
fi
