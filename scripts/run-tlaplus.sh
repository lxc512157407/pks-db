#!/usr/bin/env bash
# 一键运行 PKS-DB 的 TLA+ 形式化验证（TLC model checker）。
#
# 机器无 Java 时自动下载 Azul Zulu JDK 17（cdn.azul.com，CN 网络可用）；
# tla2tools.jar 自动从 ghproxy.net（优先）/ GitHub release 下载。
# 已装 Java 则直接复用，无需下载。
#
# 用法：
#   bash scripts/run-tlaplus.sh                 # 跑全部规范
#   bash scripts/run-tlaplus.sh RaftSafety       # 只跑单个
#   bash scripts/run-tlaplus.sh RaftMultiSlot
#
# 退出码：任一规范出现不变量违例或非 0 退出则整体非 0（可被 CI 阻断）。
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

# 3) 运行 TLC（在临时目录跑，避免污染 docs/formal-verification）
run_spec() {
  local name="$1"
  local tla="${name}.tla"
  local cfg="${name}.cfg"
  if [ ! -f "$SPEC_DIR/$tla" ] || [ ! -f "$SPEC_DIR/$cfg" ]; then
    echo "::error::缺少规范文件: $SPEC_DIR/$tla 或 $SPEC_DIR/$cfg" >&2; return 1
  fi
  local work
  work="$(mktemp -d)"
  cp "$SPEC_DIR/$tla" "$SPEC_DIR/$cfg" "$work/"
  echo "===== TLC: $name ====="
  ( cd "$work" && "$JAVA_BIN" -Xmx3g -XX:+UseParallelGC -jar "$JAR" -workers auto -fp 128 "$tla" )
  local rc=$?
  rm -rf "$work" 2>/dev/null || true   # 临时目录仅做卫生清理；Windows 下 TLC 刚写的 trace 文件可能暂锁，忽略删除失败
  return $rc
}

# 负向测试：该规范“应当触发违例”（证明规约确实在盯这条铁律）。
# 若 TLC 返回非 0（抓到违例）则视为通过；若返回 0（没抓到）则规约已失效，脚本报错。
run_negative_spec() {
  local name="$1"
  local tla="${name}.tla"
  local cfg="${name}.cfg"
  if [ ! -f "$SPEC_DIR/$tla" ] || [ ! -f "$SPEC_DIR/$cfg" ]; then
    echo "::error::缺少规范文件: $SPEC_DIR/$tla 或 $SPEC_DIR/$cfg" >&2; return 1
  fi
  local work
  work="$(mktemp -d)"
  cp "$SPEC_DIR/$tla" "$SPEC_DIR/$cfg" "$work/"
  echo "===== TLC (负向, 期望违例): $name ====="
  # 负向测试“期望” TLC 返回非 0（抓到违例）；用 if/else 捕获退出码，避免 set -e 因预期内的非 0 直接中断脚本。
  if ( cd "$work" && "$JAVA_BIN" -Xmx3g -XX:+UseParallelGC -jar "$JAR" -workers auto -fp 128 "$tla" ); then
    local rc=0
  else
    local rc=$?
  fi
  rm -rf "$work" 2>/dev/null || true   # 临时目录仅做卫生清理；Windows 下 TLC 刚写的 trace 文件可能暂锁，忽略删除失败
  if [ $rc -ne 0 ]; then
    echo ":: 负向测试按预期触发违例（规约敏感性 OK）"
    return 0
  else
    echo "::error::负向测试未触发违例，规约可能已失效: $name" >&2
    return 1
  fi
}

if [ $# -ge 1 ]; then
  if [ "$1" = "--negative" ]; then
    shift
    run_negative_spec "$1"
  else
    run_spec "$1"
  fi
else
  run_spec RaftSafety
  run_spec RaftMultiSlot
  run_spec LeaderLease
  run_spec Membership
  run_spec WALRecovery
  run_spec SITransaction
  run_negative_spec Membership_buggy
  run_negative_spec WALRecovery_buggy
  run_negative_spec SITransaction_buggy
fi
