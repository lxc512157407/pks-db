#!/bin/bash
# 内置角色权限安全 lint（超一线路线图第 2 层：防回归机制）
#
# 背景：🔴-18.100 修复——BUILTIN_PUBLIC 曾被赋予全集群 CRUD 权限，等于默认部署
# 无认证即可破坏数据。已收窄为只读。本 lint 是该修复的**编译期回归保护**：
# 防止未来有人（误）给只读内置角色加回写权限。
#
# 规则：以下内置角色的 permissions 中不得出现写权限（Insert/Update/Delete/
#       CreateTable/Drop/TransactionControl）：
#   - BUILTIN_PUBLIC    （匿名主体默认角色——最敏感）
#   - BUILTIN_READ_ONLY （字面语义即只读）
#   - BUILTIN_AGENT_SCOPED / BUILTIN_VECTOR_SEARCH （由运行时沙箱注入，声明处应空）
#
# 写权限来源：src/auth/rbac.rs 的 Privilege 枚举（rbac.rs:51-67）。
# 检测策略：在 BUILTIN_PUBLIC/BUILTIN_READ_ONLY 的 Role{...} 块内，若 permissions
# 向量含写 Privilege 字面量，则报错。
#
# 设计（对齐 check-unimplemented.sh 风格）：
#   - set -euo pipefail
#   - GitHub Actions ::error:: 注解（PR 上标红，定位到 file:line）
#   - 白名单：无（规则硬约束，不应豁免）
#
# 用法: bash scripts/check-builtin-roles-safety.sh
# 环境:
#   PKS_BUILTIN_WARN_ONLY=1   仅 Warning 不阻断（过渡期）

set -euo pipefail

WARN_ONLY="${PKS_BUILTIN_WARN_ONLY:-0}"
RBAC_FILE="src/auth/rbac.rs"

if [[ ! -f "$RBAC_FILE" ]]; then
  echo "::error file=$RBAC_FILE::找不到 RBAC 定义文件，安全 lint 无法执行"
  exit 1
fi

# 写权限字面量（Privilege 枚举的写操作子集，rbac.rs:51-67）
WRITE_PRIVS="Insert|Update|Delete|CreateTable|Drop|TransactionControl"

errors=0

# 提取 BUILTIN_PUBLIC / BUILTIN_READ_ONLY 的 Role{...} 块（name 行到下一个 is_builtin 之间的 permissions 行）。
# 用 awk 跨行追踪状态机：进入目标角色块后，检查 permissions 向量里的写权限字面量。
check_role_block() {
  local role="$1"
  # awk：找 "name: <ROLE>.into()" 行开始，到 "is_builtin: true" 结束为一个块，
  # 块内若出现 perm(<WRITE_PRIV>) 或 <WRITE_PRIV>, Resource 则报错。
  # WP 用 -v 注入正则（避免 awk 内 shell 变量展开）。
  local wp="($WRITE_PRIVS)"
  awk -v role="$role" -v wp="$wp" '
    BEGIN { in_block = 0; violation = "" }
    $0 ~ "name: " role "\\." { in_block = 1; start_nr = NR }
    in_block && /is_builtin:/ {
      if (violation != "") {
        printf "::error file=src/auth/rbac.rs,line=%d::BUILTIN 角色 %s 的 permissions 含写权限 %s（违反 fail-closed：只读内置角色不得赋写权限，见 🔴-18.100）\n", start_nr, role, violation
        exit 1
      }
      in_block = 0; violation = ""
    }
    in_block {
      if ($0 ~ /^[[:space:]]*\/\//) next
      if (match($0, wp)) {
        v = substr($0, RSTART, RLENGTH)
        if (violation == "") violation = v
        else violation = violation "|" v
      }
    }
  ' "$RBAC_FILE" || return 1
  return 0
}

for role in BUILTIN_PUBLIC BUILTIN_READ_ONLY; do
  if ! check_role_block "$role"; then
    errors=$((errors + 1))
  fi
done

if [[ $errors -gt 0 ]]; then
  if [[ "$WARN_ONLY" == "1" ]]; then
    echo "::warning::BUILTIN 角色安全 lint 发现 $errors 处违规（WARN_ONLY 模式不阻断）"
  else
    echo "::error::BUILTIN 角色安全 lint 发现 $errors 处违规：只读内置角色被赋写权限（🔴-18.100 回归）。修复：移除该角色的写权限，或换用需显式注入的 BUILTIN_READ_WRITE。"
    exit 1
  fi
else
  echo "✅ BUILTIN 角色安全检查通过：只读内置角色（PUBLIC/READ_ONLY）无写权限"
fi
