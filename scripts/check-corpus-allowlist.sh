#!/usr/bin/env bash
# 语料白名单守卫：主仓只允许三个自包含语料目录被跟踪。
#
# 背景：MySQL MTR / TiDB MTR 等外部语料为 GPL 系许可，不能随 Apache-2.0
# 主仓分发；它们由私有语料库在测试运行时提供（工作区 corpus/ 下有副本
# 但被 .gitignore 排除）。本脚本防止 `git add -f` 或新克隆误提交。
#
# 白名单：corpus/pg-regress-slt/（PG License 衍生，声明见 THIRD_PARTY_NOTICES.md）
#         corpus/pgvector-slt/（同上）
#         corpus/pks-native/（自研，Apache-2.0）
set -u
cd "$(dirname "$0")/.." || exit 2
ALLOW='^corpus/(pg-regress-slt|pgvector-slt|pks-native)/'

count=$(git ls-files corpus | wc -l | tr -d ' ')
viol=$(git ls-files corpus | grep -vE "$ALLOW" || true)

# 自检：白名单正则必须能放行合法路径、抓出非法路径
if ! printf 'corpus/pg-regress-slt/x.slt\n' | grep -qE "$ALLOW"; then
  echo "[FAIL] selftest：白名单正则拒了合法路径（守卫失效）" >&2
  exit 2
fi
if printf 'corpus/mysql-mtr-slt/x.slt\n' | grep -qE "$ALLOW"; then
  echo "[FAIL] selftest：白名单正则放行了非法路径（守卫失效）" >&2
  exit 2
fi

if [ -n "$viol" ]; then
  echo "[FAIL] 主仓跟踪了白名单之外的语料（私有语料库不得入主仓）：" >&2
  echo "$viol" | head -20 >&2
  exit 1
fi

echo "[OK] 语料白名单：$count 个跟踪文件，全部位于 pg-regress-slt / pgvector-slt / pks-native"
