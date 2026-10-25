#!/usr/bin/env bash
# MySQL 方向差分对拍 harness（BATCH-140 Phase 1）：同一语句序列发真 MySQL
# (WSL, 默认 socket) 与 pks-mywire (宿主 7306, api_key 认证)，逐条对拍输出。
#
# 与 corpus/resp/diff_redis_harness.sh 同款形态（plan43 A.14 的验证门模式
# 平移到 MySQL 方向——第三生态首次拿到结果级验证设施）：
#   PASS           两端输出一致
#   FAIL           两端都执行但输出不同（真方言差异——分类账素材）
#   SKIP_MISSING   pks 端报 unknown/unsupported（命令面缺口，非 bug）
#   SKIP_NOT_COMP  输出次序/元数据实现差异（排序后可比）
#
# 前置：
#   1. WSL 真 MySQL 8.x（默认 socket，root 免密）
#   2. 宿主 pks-mywire 带 PKS_SERVER_API_KEY 起 0.0.0.0:7306
#   3. mysql client ≥ 5.7（--batch --raw 形态稳定）
#
# 用法（WSL 内）：
#   PKS_HOST=<宿主IP> bash corpus/my/diff_mysql_harness.sh
set -u

MY="mysql --batch --raw --skip-column-names"
MY_PKI_ARGS=(-u root)
export MYSQL_PWD=test123  # -p 的 CLI 警告会污染对拍输出，走环境变量

MYSQL_LOCAL=(mysql -u root --batch --raw --skip-column-names)
MYSQL_PKS=(mysql -h "${PKS_HOST:-172.28.112.1}" -P 7306 --protocol=TCP "${MY_PKI_ARGS[@]}" --batch --raw --skip-column-names)

pass=0; fail=0; skip_m=0; skip_c=0
declare -a FAILED

# 起跑前探活（Fail-Fast，同 redis harness 教训：不起就红着退出，不空转）
"${MYSQL_LOCAL[@]}" -e "SELECT 1" >/dev/null 2>&1 || { echo "FATAL: WSL MySQL 不可达" >&2; exit 2; }
"${MYSQL_PKS[@]}" -e "SELECT 1" >/dev/null 2>&1 || { echo "FATAL: pks-mywire 不可达（PKS_HOST 对？服务起没起？）" >&2; exit 2; }

run_one() {
  local -a cmd=("$@")
  timeout 5 "${cmd[@]}" 2>&1
}

# 结果行次序不定（无 ORDER BY 的集合运算/IN 列表）——sort 后比
needs_sort() {
  case "$1" in
    SHOW\ TABLES|SHOW\ DATABASES) return 0 ;;
  esac
  return 1
}

check() {
  local desc="$1"; shift
  local a b
  if needs_sort "$1"; then
    a=$(run_one "${MYSQL_LOCAL[@]}" -e "$*" | sort)
    b=$(run_one "${MYSQL_PKS[@]}" -e "$*" | sort)
  else
    a=$(run_one "${MYSQL_LOCAL[@]}" -e "$*")
    b=$(run_one "${MYSQL_PKS[@]}" -e "$*")
  fi
  # pks 端 unknown / unsupported / not supported → 命令面缺口
  if [[ "$b" == *"unknown command"* || "$b" == *"Unsupported"* || "$b" == *"not supported"* || "$b" == *"SQLSTATE"*"not supported"* ]]; then
    skip_m=$((skip_m+1)); return
  fi
  # 双端同错（如同样拒绝某语法）→ 一致即过
  if [[ "$a" == ERROR* && "$b" == ERROR* ]]; then
    # 错误码+信息全等才算 PASS（错码同/文案异归 FAIL——文案对齐是方言面之一）
    if [[ "$a" == "$b" ]]; then pass=$((pass+1)); else fail=$((fail+1)); FAILED+=("$desc"); fi
    return
  fi
  # 元数据/身份面（META: 前缀场景）：pks 报自己的真实身份（版本串/库清单）
  # ——目标是与真 MySQL "形态同构"而非"冒充 Ubuntu 发行版"。有正常输出
  # （非 ERROR）即算形态达成，归 SKIP_NOT_COMP。
  if [[ "$desc" == META:* && "$b" != ERROR* ]]; then
    skip_c=$((skip_c+1)); return
  fi
  if [[ "$a" == "$b" ]]; then
    pass=$((pass+1))
  else
    fail=$((fail+1)); FAILED+=("$desc")
    if [[ -n "${VERBOSE:-}" ]]; then
      echo "=== DIFF: $desc"
      echo "--- mysql:"; echo "$a" | head -6
      echo "--- pks:";   echo "$b" | head -6
    fi
  fi
}

########## 场景 ##########

# ── 基础标量/类型面（方言高发区第一批）──
check "SELECT 1" "SELECT 1"
check "SELECT 算术" "SELECT 1+2*3, 10/4, 10 DIV 3, 10 % 3"
check "SELECT 字符串拼接" "SELECT CONCAT('a','b','c'), 'x' 'y'"
check "SELECT 字符串函数" "SELECT UPPER('ab'), LOWER('AB'), LENGTH('中文'), CHAR_LENGTH('中文'), SUBSTRING('abcdef',2,3), TRIM('  x  '), REPLACE('aXbX','X','Y')"
check "SELECT NULL 语义" "SELECT NULL IS NULL, NULL IS NOT NULL, NULL = NULL, IFNULL(NULL,'d'), COALESCE(NULL,NULL,3), ISNULL(NULL)"
check "SELECT 布尔" "SELECT 1=1, 1<>2, 2<1, 'a'<'b', 3 IN (1,2,3), 4 NOT IN (1,2), 5 BETWEEN 1 AND 10"
check "SELECT CAST" "SELECT CAST('123' AS SIGNED), CAST(3.7 AS SIGNED), CAST(3.7 AS DECIMAL(4,1)), CAST(42 AS CHAR)"
check "SELECT 日期函数" "SELECT DATE_FORMAT('2026-01-02','%Y/%m'), YEAR('2026-05-06'), MONTH('2026-05-06'), DAY('2026-05-06'), DATEDIFF('2026-01-10','2026-01-01')"
check "SELECT 流程函数" "SELECT IF(1>0,'t','f'), IFNULL(NULL,7), NULLIF(3,3), CASE WHEN 1>0 THEN 'y' ELSE 'n' END, CASE 2 WHEN 1 THEN 'a' WHEN 2 THEN 'b' END"
check "SELECT 聚合标量" "SELECT GREATEST(1,5,3), LEAST(4,2,8), ABS(-9), ROUND(3.567,2), FLOOR(3.9), CEIL(3.1), MOD(10,3), POW(2,10), SQRT(16)"

# ── 隐式转换/比较语义（MySQL 方言最深处）──
check "隐式数值字符串比较" "SELECT '5'=5, '5.0'=5, 'abc'=0, ''=0, '  7 '=7"
check "字符串数值运算" "SELECT '3'+'4', '3'+'x', '9'-'2'"
check "比较运算链" "SELECT 1<2<3, 3>2>1"

# ── 会话/元数据（mywire 网关面）──
check "META: SELECT VERSION" "SELECT VERSION()"
check "META: SELECT @@version_comment" "SELECT @@version_comment"
check "META: SHOW DATABASES" "SHOW DATABASES"

########## 汇总 ##########
echo ""
echo "=========================================="
echo "PASS=$pass  FAIL=$fail  SKIP_MISSING=$skip_m  SKIP_NOT_COMP=$skip_c"
if [[ $fail -gt 0 ]]; then
  printf 'FAILED: %s\n' "${FAILED[@]}"
  exit 1
fi
echo "ALL PASS"
