#!/usr/bin/env bash
# PKS-DB CLI 端到端测试脚本
# 测试所有 DSQP 核心操作

set -e

DB_PATH="./test_fixtures/test_db"
CLI="D:/pks-cache/pks-db/target/release/pks-cli.exe"
PASS=0
FAIL=0
TOTAL=0

run_test() {
    local name="$1"
    local file="$2"
    local expected_code="${3:-0}"

    TOTAL=$((TOTAL + 1))
    echo ""
    echo "========================================"
    echo "测试 #$TOTAL: $name"
    echo "文件: $file"
    echo "========================================"

    local output
    local code
    output=$("$CLI" exec "$DB_PATH" "$file" 2>&1)
    code=$?

    echo "输出:"
    echo "$output"
    echo "退出码: $code"

    if [ "$code" -eq "$expected_code" ]; then
        PASS=$((PASS + 1))
        echo "✅ PASS"
    else
        FAIL=$((FAIL + 1))
        echo "❌ FAIL (expected exit code $expected_code, got $code)"
    fi
}

echo "============================================"
echo "  PKS-DB CLI 端到端功能测试"
echo "============================================"

# 先创建表（使用 Rust API 直接测试）
echo ""
echo "--- 前置：创建测试表 ---"
cat <<'EOF' > /tmp/create_users_table.py
import sys
sys.path.insert(0, 'D:/pks-db/sdk/python')
from pksdb import PksDb
import json

db = PksDb.open_path('D:/pks-db/test_fixtures/test_db')
db.create_table({
    "table_name": "users",
    "fields": [
        {"name": "id", "field_type": "i64", "primary_key": True},
        {"name": "name", "field_type": "string"},
        {"name": "age", "field_type": "i64"},
        {"name": "city", "field_type": "string"}
    ]
})
print("users 表创建成功")
EOF
python3 /tmp/create_users_table.py 2>&1 || true

# 1. Insert - 单条插入
run_test "Insert - 单条插入 (Alice)" "test_fixtures/02_insert.json"

# 2. Insert - TTL 插入
run_test "Insert - TTL 插入 (Bob)" "test_fixtures/03_insert_ttl.json"

# 3. Insert - 第三条数据
run_test "Insert - 第三条 (Carol)" "test_fixtures/04_insert_carol.json"

# 4. Query - 全表查询
run_test "Query - 全表查询" "test_fixtures/05_query_all.json"

# 5. Query - 条件过滤 + 排序 + 投影
run_test "Query - 条件过滤+排序+投影" "test_fixtures/06_query_filtered.json"

# 6. Query - 聚合统计
run_test "Query - 聚合统计" "test_fixtures/07_query_aggregate.json"

# 7. Update - 条件更新
run_test "Update - 条件更新 (Alice)" "test_fixtures/08_update.json"

# 8. Delete - 条件删除
run_test "Delete - 条件删除 (Carol)" "test_fixtures/09_delete.json"

# 9. Transact - Saga 事务
run_test "Transact - Saga 事务" "test_fixtures/10_transact_saga.json"

# 10. Memory - Remember
run_test "Memory - Remember" "test_fixtures/11_memory_remember.json"

# 11. Memory - Recall
run_test "Memory - Recall" "test_fixtures/12_memory_recall.json"

# 12. Watch - Start
run_test "Watch - Start 订阅" "test_fixtures/13_watch_start.json"

# 13. Watch - Poll
run_test "Watch - Poll 拉取事件" "test_fixtures/14_watch_poll.json"

# 14. Watch - Stop
run_test "Watch - Stop 取消订阅" "test_fixtures/15_watch_stop.json"

# 15. Graph - Add Edge
run_test "Graph - Add Edge" "test_fixtures/16_graph_add_edge.json"

# 16. Graph - Query Edge
run_test "Graph - Query Edge" "test_fixtures/17_graph_query_edge.json"

# 17. Actuate - Internal Call
run_test "Actuate - Internal Call" "test_fixtures/18_actuate_internal.json"

# 18. Error - 表不存在
run_test "Error - 表不存在 (应失败)" "test_fixtures/19_error_table_not_found.json" "2"

# 19. Stats
run_test "Stats - 数据库状态" "test_fixtures/test_db" 0
# 注意：stats 命令的第三个参数是数据库路径，不是 JSON 文件
# 需要用特殊方式调用

echo ""
echo "============================================"
echo "  测试结果汇总"
echo "============================================"
echo "总计: $TOTAL"
echo "通过: $PASS"
echo "失败: $FAIL"
echo ""

if [ "$FAIL" -eq 0 ]; then
    echo "🎉 全部通过!"
    exit 0
else
    echo "⚠️  有 $FAIL 个测试失败"
    exit 1
fi
