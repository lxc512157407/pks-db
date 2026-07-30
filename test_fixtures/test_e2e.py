#!/usr/bin/env python3
"""PKS-DB Python SDK 端到端功能测试脚本 — 验证 DSQP 协议所有核心操作

操作名称映射（DsqpOperation enum）:
  query        → select
  memory       → remember / recall / forget
  watch        → subscribe (data.watch_action: push/stop/pull)
  graph        → graph_add_edge / graph_query_edge / graph_query_degree / graph_top_nodes
  transact     → saga
"""

import sys
import os
import json
import time
import shutil

sys.path.insert(0, r"D:\pks-db\sdk\python")

DLL_PATH = r"D:\pks-cache\pks-db\target\release\pks_db.dll"
DB_PATH = r"D:\pks-db\test_fixtures\test_db"

from pksdb import PksDb

# ── 统计 ──
PASS = 0
FAIL = 0
TOTAL = 0
RESULTS = []

def test(name, func):
    global PASS, FAIL, TOTAL
    TOTAL += 1
    print(f"\n{'='*60}")
    print(f"Test #{TOTAL}: {name}")
    print(f"{'='*60}")
    start = time.time()
    try:
        result = func()
        elapsed = time.time() - start
        if result:
            PASS += 1
            status = "PASS"
        else:
            FAIL += 1
            status = "FAIL"
    except Exception as e:
        elapsed = time.time() - start
        FAIL += 1
        status = f"ERROR: {e}"
        result = False
    print(f"  Result: {status}  ({elapsed:.3f}s)")
    RESULTS.append((TOTAL, name, status, elapsed))
    return result


# ═══════════════════════════════════════════════════════════════
#  初始化数据库
# ═══════════════════════════════════════════════════════════════
print("Initializing database...")
if os.path.exists(DB_PATH):
    shutil.rmtree(DB_PATH)
db = PksDb(db_path=DB_PATH, dll_path=DLL_PATH)
print(f"Database opened: {DB_PATH}")


# ═══════════════════════════════════════════════════════════════
#  Test 1: CreateTable
# ═══════════════════════════════════════════════════════════════
def test_create_table():
    db.create_table({
        "table_name": "users",
        "fields": [
            {"name": "id",   "field_type": "i64",   "primary_key": True},
            {"name": "name", "field_type": "string"},
            {"name": "age",  "field_type": "i64"},
            {"name": "city", "field_type": "string"}
        ]
    })
    resp = db.execute({"operation": "select", "table": "users"})
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return resp.get("status") == "success"

test("CreateTable - users", test_create_table)


# ═══════════════════════════════════════════════════════════════
#  Test 2: Insert - single
# ═══════════════════════════════════════════════════════════════
def test_insert_single():
    resp = db.execute({
        "operation": "insert",
        "table": "users",
        "data": {"name": "Alice", "age": 28, "city": "Beijing"}
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return resp.get("status") == "success"

test("Insert - single (Alice)", test_insert_single)


# ═══════════════════════════════════════════════════════════════
#  Test 3: Insert - TTL
# ═══════════════════════════════════════════════════════════════
def test_insert_ttl():
    resp = db.execute({
        "operation": "insert",
        "table": "users",
        "data": {"name": "Bob", "age": 35, "city": "Shanghai"},
        "ttl": 3600
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return resp.get("status") == "success"

test("Insert - TTL (Bob)", test_insert_ttl)


# ═══════════════════════════════════════════════════════════════
#  Test 4: Insert - bulk
# ═══════════════════════════════════════════════════════════════
def test_insert_bulk():
    resp = db.execute({
        "operation": "insert",
        "table": "users",
        "data": [
            {"name": "Carol", "age": 24, "city": "Beijing"},
            {"name": "Dave",  "age": 42, "city": "Shenzhen"},
            {"name": "Eve",   "age": 31, "city": "Shanghai"}
        ]
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return resp.get("status") == "success"

test("Insert - bulk (Carol/Dave/Eve)", test_insert_bulk)


# ═══════════════════════════════════════════════════════════════
#  Test 5: Insert - Upsert
# ═══════════════════════════════════════════════════════════════
def test_insert_upsert():
    db.execute({"operation": "insert", "table": "users",
                "data": {"name": "Frank", "age": 25, "city": "Chengdu"}})
    resp = db.execute({
        "operation": "upsert",
        "table": "users",
        "data": {"name": "Frank", "age": 26}
    })
    print(f"  Upsert Frank: {json.dumps(resp, ensure_ascii=False)}")
    verify = db.execute({
        "operation": "select", "table": "users",
        "filters": {"name": "Frank"}, "select": ["name", "age"]
    })
    print(f"  Verify: {json.dumps(verify, ensure_ascii=False)}")
    data = verify.get("data", [])
    return bool(data) and data[0].get("age") == 26

test("Insert - Upsert (Frank)", test_insert_upsert)


# ═══════════════════════════════════════════════════════════════
#  Test 6: Select - all rows
# ═══════════════════════════════════════════════════════════════
def test_select_all():
    resp = db.execute({"operation": "select", "table": "users"})
    print(f"  total={resp.get('total')}, rows={len(resp.get('data', []))}")
    print(f"  data: {json.dumps(resp.get('data', [])[:3], ensure_ascii=False)}...")
    return resp.get("total", 0) >= 5

test("Select - all rows", test_select_all)


# ═══════════════════════════════════════════════════════════════
#  Test 7: Select - equality filter
# ═══════════════════════════════════════════════════════════════
def test_select_filter_eq():
    resp = db.execute({
        "operation": "select", "table": "users",
        "filters": {"city": "Beijing"},
        "select": ["name", "age"]
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    data = resp.get("data", [])
    return len(data) > 0

test("Select - filter city=Beijing", test_select_filter_eq)


# ═══════════════════════════════════════════════════════════════
#  Test 8: Select - math filter (age > 30)
# ═══════════════════════════════════════════════════════════════
def test_select_filter_gt():
    resp = db.execute({
        "operation": "select", "table": "users",
        "filters": {"age": {">": 30}},
        "select": ["name", "age"]
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    data = resp.get("data", [])
    return all(d.get("age", 0) > 30 for d in data)

test("Select - filter age>30", test_select_filter_gt)


# ═══════════════════════════════════════════════════════════════
#  Test 9: Select - order by + limit
# ═══════════════════════════════════════════════════════════════
def test_select_order_limit():
    resp = db.execute({
        "operation": "select", "table": "users",
        "order_by": [{"field": "age", "dir": "desc"}],
        "limit": 3,
        "select": ["name", "age"]
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    data = resp.get("data", [])
    if len(data) < 2:
        return False
    for i in range(len(data) - 1):
        if data[i].get("age", 0) < data[i+1].get("age", 0):
            return False
    return True

test("Select - order by desc + limit 3", test_select_order_limit)


# ═══════════════════════════════════════════════════════════════
#  Test 10: Select - distinct
# ═══════════════════════════════════════════════════════════════
def test_select_distinct():
    resp = db.execute({
        "operation": "select", "table": "users",
        "select": ["city"], "distinct": True
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    data = resp.get("data", [])
    cities = [d.get("city") for d in data if d.get("city")]
    return len(cities) == len(set(cities))

test("Select - distinct cities", test_select_distinct)


# ═══════════════════════════════════════════════════════════════
#  Test 11: Aggregate - count
# ═══════════════════════════════════════════════════════════════
def test_aggregate():
    resp = db.execute({
        "operation": "aggregate", "table": "users",
        "aggregate": {"function": "count"}
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return resp.get("total", 0) > 0

test("Aggregate - count", test_aggregate)


# ═══════════════════════════════════════════════════════════════
#  Test 12: Update - conditional
# ═══════════════════════════════════════════════════════════════
def test_update():
    resp = db.execute({
        "operation": "update", "table": "users",
        "filters": {"name": "Alice"},
        "data": {"age": 29, "city": "Guangzhou"}
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    verify = db.execute({
        "operation": "select", "table": "users",
        "filters": {"name": "Alice"}, "select": ["name", "age", "city"]
    })
    data = verify.get("data", [])
    if data:
        return data[0].get("age") == 29 and data[0].get("city") == "Guangzhou"
    return False

test("Update - Alice age->29 city->Guangzhou", test_update)


# ═══════════════════════════════════════════════════════════════
#  Test 13: Update - bulk
# ═══════════════════════════════════════════════════════════════
def test_update_bulk():
    resp = db.execute({
        "operation": "update", "table": "users",
        "filters": {"city": "Beijing"},
        "data": {"city": "Beijing-City"}
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    verify = db.execute({
        "operation": "select", "table": "users",
        "filters": {"city": "Beijing-City"}, "select": ["name"]
    })
    return len(verify.get("data", [])) > 0

test("Update - bulk Beijing->Beijing-City", test_update_bulk)


# ═══════════════════════════════════════════════════════════════
#  Test 14: Delete - conditional
# ═══════════════════════════════════════════════════════════════
def test_delete():
    resp = db.execute({
        "operation": "delete", "table": "users",
        "filters": {"name": "Eve"}
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    verify = db.execute({
        "operation": "select", "table": "users",
        "filters": {"name": "Eve"}
    })
    return len(verify.get("data", [])) == 0

test("Delete - Eve", test_delete)


# ═══════════════════════════════════════════════════════════════
#  Test 15: Saga transaction
# ═══════════════════════════════════════════════════════════════
def test_saga():
    resp = db.execute({
        "operation": "saga",
        "table": "users",
        "steps": [
            {
                "name": "add_gift",
                "operation": "insert",
                "table": "users",
                "data": {"name": "GiftUser", "age": 99, "city": "Mars"}
            }
        ],
        "compensations": {
            "add_gift": {
                "name": "remove_gift",
                "operation": "delete",
                "table": "users",
                "filters": {"name": "GiftUser"}
            }
        }
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    verify = db.execute({
        "operation": "select", "table": "users",
        "filters": {"name": "GiftUser"}
    })
    return len(verify.get("data", [])) > 0

test("Saga - transaction", test_saga)


# ═══════════════════════════════════════════════════════════════
#  Test 16: Remember
# ═══════════════════════════════════════════════════════════════
def test_remember():
    resp = db.execute({
        "operation": "remember",
        "table": "memory_store",
        "data": {
            "content": "Alice loves Python programming",
            "importance": 0.8
        },
        "scope": "session"
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return resp.get("status") == "success"

test("Remember - store memory", test_remember)


# ═══════════════════════════════════════════════════════════════
#  Test 17: Recall
# ═══════════════════════════════════════════════════════════════
def test_recall():
    resp = db.execute({
        "operation": "recall",
        "table": "memory_store",
        "query_text": "programming language",
        "top_k": 5
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return "data" in resp

test("Recall - search memories", test_recall)


# ═══════════════════════════════════════════════════════════════
#  Test 18: Forget
# ═══════════════════════════════════════════════════════════════
def test_forget():
    # First find the memory id
    query_resp = db.execute({
        "operation": "recall",
        "table": "memory_store",
        "query_text": "Python"
    })
    data = query_resp.get("data", [])
    if not data:
        print("  No memories found to forget")
        return True  # nothing to forget, OK
    mem_id = data[0].get("id")
    print(f"  Forgetting memory id={mem_id}")

    resp = db.execute({
        "operation": "forget",
        "table": "memory_store",
        "data": {"id": mem_id}
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return resp.get("status") == "success"

test("Forget - delete memory by id", test_forget)


# ═══════════════════════════════════════════════════════════════
#  Test 19: Subscribe - pull events
# ═══════════════════════════════════════════════════════════════
def test_subscribe_pull():
    resp = db.execute({
        "operation": "subscribe",
        "table": "users",
        "since": 0
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return resp.get("status") == "success"

test("Subscribe - pull events", test_subscribe_pull)


# ═══════════════════════════════════════════════════════════════
#  Test 20: Subscribe - stop
# ═══════════════════════════════════════════════════════════════
def test_subscribe_stop():
    resp = db.execute({
        "operation": "subscribe",
        "table": "users",
        "data": {"watch_action": "stop", "subscription_id": 1}
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return resp.get("status") == "success"

test("Subscribe - stop subscription", test_subscribe_stop)


# ═══════════════════════════════════════════════════════════════
#  Test 21: Graph - Add Edge
# ═══════════════════════════════════════════════════════════════
def test_graph_add_edge():
    resp = db.execute({
        "operation": "graph_add_edge",
        "table": "users",
        "src": "Alice",
        "dst": "Bob",
        "weight": 1
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return resp.get("status") == "success"

test("GraphAddEdge - Alice->Bob", test_graph_add_edge)


# ═══════════════════════════════════════════════════════════════
#  Test 22: Graph - Query Edge
# ═══════════════════════════════════════════════════════════════
def test_graph_query_edge():
    resp = db.execute({
        "operation": "graph_query_edge",
        "table": "users",
        "src": "Alice",
        "dst": "Bob"
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return "data" in resp

test("GraphQueryEdge - Alice->Bob", test_graph_query_edge)


# ═══════════════════════════════════════════════════════════════
#  Test 23: Graph - Query Degree
# ═══════════════════════════════════════════════════════════════
def test_graph_query_degree():
    resp = db.execute({
        "operation": "graph_query_degree",
        "table": "users",
        "node": "Alice"
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return "data" in resp

test("GraphQueryDegree - Alice", test_graph_query_degree)


# ═══════════════════════════════════════════════════════════════
#  Test 24: Graph - Top Nodes
# ═══════════════════════════════════════════════════════════════
def test_graph_top_nodes():
    resp = db.execute({
        "operation": "graph_top_nodes",
        "table": "users",
        "top_k": 5
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return "data" in resp

test("GraphTopNodes - top 5", test_graph_top_nodes)


# ═══════════════════════════════════════════════════════════════
#  Test 25: Actuate - trigger
# ═══════════════════════════════════════════════════════════════
def test_actuate():
    resp = db.execute({
        "operation": "actuate",
        "table": "users",
        "data": {
            "action_type": "trigger",
            "target": "test_trigger",
            "payload": {"key": "value"}
        }
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return resp.get("status") == "success"

test("Actuate - trigger test_trigger", test_actuate)


# ═══════════════════════════════════════════════════════════════
#  Test 26: Metrics
# ═══════════════════════════════════════════════════════════════
def test_metrics():
    resp = db.execute({"operation": "metrics", "table": "users"})
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    data = resp.get("data", [])
    if data:
        return "query_count" in data[0]
    return False

test("Metrics - database stats", test_metrics)


# ═══════════════════════════════════════════════════════════════
#  Test 27: Error - table not found
# ═══════════════════════════════════════════════════════════════
def test_error_table_not_found():
    resp = db.execute({"operation": "select", "table": "nonexistent_table"})
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return resp.get("error") is not None

test("Error - table not found", test_error_table_not_found)


# ═══════════════════════════════════════════════════════════════
#  Test 28: Error - field not found
# ═══════════════════════════════════════════════════════════════
def test_error_field_not_found():
    resp = db.execute({
        "operation": "select", "table": "users",
        "select": ["name", "nonexistent_field"]
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return resp.get("error") is not None

test("Error - field not found", test_error_field_not_found)


# ═══════════════════════════════════════════════════════════════
#  Test 29: Dry Run
# ═══════════════════════════════════════════════════════════════
def test_dry_run():
    resp = db.execute({
        "operation": "select", "table": "users",
        "filters": {"age": {">": 20}},
        "dry_run": True
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return resp.get("status") == "success"

test("Dry Run - validation only", test_dry_run)


# ═══════════════════════════════════════════════════════════════
#  Test 30: Idempotency
# ═══════════════════════════════════════════════════════════════
def test_idempotency():
    req = {
        "operation": "select", "table": "users",
        "idempotency_key": "test_select_001",
        "limit": 3
    }
    resp1 = db.execute(req)
    resp2 = db.execute(req)
    print(f"  R1 total={resp1.get('total')}, R2 total={resp2.get('total')}")
    return resp1.get("total") == resp2.get("total")

test("Idempotency - same key returns same result", test_idempotency)


# ═══════════════════════════════════════════════════════════════
#  Test 31: Trace ID
# ═══════════════════════════════════════════════════════════════
def test_trace_id():
    resp = db.execute({
        "operation": "select", "table": "users",
        "trace_id": "test-trace-001",
        "limit": 1
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return resp.get("trace_id") is not None

test("Trace ID - request tracing", test_trace_id)


# ═══════════════════════════════════════════════════════════════
#  Test 32: Multi-condition filter ($and/$or)
# ═══════════════════════════════════════════════════════════════
def test_compound_filter():
    resp = db.execute({
        "operation": "select", "table": "users",
        "filters": {
            "$or": [
                {"city": "Shanghai"},
                {"age": {">": 40}}
            ]
        },
        "select": ["name", "age", "city"]
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    data = resp.get("data", [])
    for d in data:
        age = d.get("age", 0)
        city = d.get("city", "")
        if age <= 40 and city != "Shanghai":
            return False
    return True

test("Select - compound filter ($or)", test_compound_filter)


# ═══════════════════════════════════════════════════════════════
#  Test 33: Vector Search (basic)
# ═══════════════════════════════════════════════════════════════
def test_vector_search():
    resp = db.execute({
        "operation": "vectorsearch",
        "table": "users",
        "vector": [0.1] * 128,
        "top_k": 3
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return "data" in resp

test("VectorSearch - basic", test_vector_search)


# ═══════════════════════════════════════════════════════════════
#  Test 34: Text Search
# ═══════════════════════════════════════════════════════════════
def test_text_search():
    resp = db.execute({
        "operation": "textsearch",
        "table": "users",
        "query_text": "Alice",
        "top_k": 3
    })
    print(f"  {json.dumps(resp, ensure_ascii=False)}")
    return "data" in resp

test("TextSearch - Alice", test_text_search)


# ═══════════════════════════════════════════════════════════════
#  Test 35: CLI stats (via subprocess)
# ═══════════════════════════════════════════════════════════════
def test_stats():
    import subprocess
    cli = r"D:\pks-cache\pks-db\target\release\pks-cli.exe"
    result = subprocess.run([cli, "stats", DB_PATH],
                            capture_output=True, text=True)
    print(f"  stdout: {result.stdout[:500]}")
    if result.returncode != 0:
        print(f"  stderr: {result.stderr[:200]}")
    return result.returncode == 0

test("CLI - stats", test_stats)


# ═══════════════════════════════════════════════════════════════
#  Summary
# ═══════════════════════════════════════════════════════════════
print("\n" + "=" * 60)
print("  TEST SUMMARY")
print("=" * 60)
print(f"Total:  {TOTAL}")
print(f"Passed: {PASS}")
print(f"Failed: {FAIL}")
print(f"Rate:   {PASS*100//TOTAL}%")
print()

if FAIL > 0:
    print("Failed tests:")
    for num, name, status, _ in RESULTS:
        if status != "PASS":
            print(f"  #{num} {name}: {status}")

print()
if FAIL == 0:
    print("ALL PASSED!")
    sys.exit(0)
else:
    print(f"{FAIL} test(s) FAILED")
    sys.exit(1)
