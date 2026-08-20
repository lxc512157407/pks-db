# Python SDK 使用

本指南介绍如何使用 PKS-DB 的 Python SDK。Python SDK 通过 **ctypes** 直接调用 Rust 编译的 DLL，无需 pip 安装、无需 PyO3，零依赖即可运行。

!!! info "零安装设计"
    PKS-DB Python SDK 不依赖任何 pip 包。它通过 Python 标准库的 `ctypes` 模块加载 Rust 编译的动态库（`.dll`/`.so`/`.dylib`），实现零安装、零编译的 Python 接入。

---

## 1. 构建 DLL

Python SDK 依赖 Rust 编译的动态库，首先需要构建：

```bash
# 克隆仓库
git clone https://github.com/lxc512157407/pks-db.git
cd pks-db

# 编译 Release 版本（生成动态库）
cargo build --release
```

编译产物位置：

| 平台 | 产物路径 |
|:---|:---|
| Windows | `target/release/pks_db.dll` |
| Linux | `target/release/libpks_db.so` |
| macOS | `target/release/libpks_db.dylib` |

!!! tip "Release 模式必选"
    务必使用 `--release` 编译。Debug 模式的性能差 10-100 倍（未开启 LTO 和优化）。

---

## 2. 安装 Python SDK

### 2.1 零 pip 安装（推荐）

将 SDK 目录加入 Python 路径即可，无需 pip：

```bash
# 方式1: 设置 PYTHONPATH
export PYTHONPATH="/path/to/pks-db/sdk/python:$PYTHONPATH"

# 方式2: 复制 pksdb 包到项目目录
cp -r /path/to/pks-db/sdk/python/pksdb ./your_project/
```

```python
# 直接导入，无需 pip install
from pksdb import PksDb
```

### 2.2 DLL 自动查找

SDK 会按以下顺序自动查找 DLL：

```
1. pksdb/ 包同目录下的 pks_db.dll
2. ../../target/release/pks_db.dll（Rust 编译产物默认位置）
3. 当前工作目录的 pks_db.dll
```

也可手动指定 DLL 路径：

```python
from pksdb import PksDb

# 手动指定 DLL 路径
db = PksDb(dll_path="/custom/path/to/pks_db.dll")
```

!!! warning "DLL 未找到"
    如果报错 `FileNotFoundError: 找不到 pks_db.dll`，请确认已执行 `cargo build --release`，或通过 `dll_path` 参数指定路径。

---

## 3. 创建 PksDb 实例

```python
from pksdb import PksDb

# 内存数据库（进程退出后数据丢失）
db = PksDb()

# 持久化数据库（当前版本仅支持内存模式，path 参数保留）
# db = PksDb(db_path="./data/mydb")

# 指定 DLL 路径
# db = PksDb(dll_path="/path/to/pks_db.dll")
```

!!! info "快捷连接函数"
    ```python
    from pksdb import connect
    db = connect()  # 等同于 PksDb()
    ```

---

## 4. 创建表（create_table）

```python
db.create_table({
    "table_name": "users",
    "fields": [
        {"name": "id", "field_type": "i64", "primary_key": True},
        {"name": "name", "field_type": "string"},
        {"name": "age", "field_type": "i64"},
        {"name": "score", "field_type": "f64"},
        {"name": "active", "field_type": "bool"},
        {"name": "embedding", "field_type": "vector", "dimension": 128},
    ],
    "relations": {}
})
```

### 字段类型映射

| Python 中的 `field_type` | Rust FieldType | 说明 |
|:---|:---|:---|
| `"i64"` | `I64` | 64 位整数 |
| `"f64"` | `F64` | 64 位浮点数 |
| `"string"` | `String` | 字符串 |
| `"bool"` | `Bool` | 布尔值 |
| `"bytes"` | `Bytes` | 二进制数据 |
| `"vector"` | `Vector(dim)` | 向量（需指定 `dimension`） |
| `"json"` | `Json` | JSON 对象 |

!!! tip "字段属性"
    ```python
    {"name": "age", "field_type": "i64", "primary_key": False, "nullable": True, "indexed": True, "zone_map": True}
    ```
    - `primary_key`: 主键标记
    - `indexed`: 构建字段索引（高选择性字段）
    - `zone_map`: 构建 Zone Map（有序字段）

---

## 5. 执行 DSQP 操作（execute）

所有操作通过 `db.execute(dsqp_request)` 执行，参数为 Python 字典。DSQP v1.5 共有 9 个操作：`query`、`insert`、`update`、`delete`、`transact`、`memory`、`watch`、`graph`、`actuate`。

### 5.1 插入数据

```python
# 单条插入
db.execute({
    "operation": "insert",
    "table": "users",
    "data": {"id": 1, "name": "张三", "age": 25, "score": 95.5, "active": True}
})

# 批量插入
db.execute({
    "operation": "insert",
    "table": "users",
    "data": [
        {"id": 2, "name": "李四", "age": 30},
        {"id": 3, "name": "王五", "age": 28}
    ]
})

# 带 TTL 的插入（3600 秒后过期）
db.execute({
    "operation": "insert",
    "table": "sessions",
    "data": {"user": "agent-1", "token": "abc123"},
    "ttl": 3600
})
```

### 5.2 查询数据

使用 `query` 操作进行数据检索，过滤运算符使用数学符号（`>`、`>=`、`<`、`<=`、`=`、`!=`）：

```python
# 条件查询
result = db.execute({
    "operation": "query",
    "table": "users",
    "select": ["name", "age"],
    "filters": {"age": {">": 25}, "active": True},
    "order_by": [{"field": "age", "dir": "desc"}],
    "page": 1,
    "page_size": 10
})

for user in result.get("data", []):
    print(user["name"], user["age"])
```

!!! warning "DSQP v1.5 格式要点"
    - 使用 `"operation": "query"`（而非旧的 `select`）。
    - 字段投影使用 `"select": ["name", "age"]`（而非 `"fields": {"users": [...]}`）。
    - 分页使用 `"page": 1, "page_size": 10`（而非 `"pagination": {"limit": ..., "offset": ...}`）。
    - 过滤运算符使用 `">"`、`">="`、`"<"`、`"<="`（而非 `$gt`、`$gte` 等）。

### 5.3 更新与删除

```python
# 更新
db.execute({
    "operation": "update",
    "table": "users",
    "filters": {"id": 1},
    "data": {"age": 26}
})

# 删除
db.execute({
    "operation": "delete",
    "table": "users",
    "filters": {"id": 3}
})
```

### 5.4 向量搜索

使用 `query` 操作并传入 `vector` 参数触发 HNSW 向量搜索：

```python
result = db.execute({
    "operation": "query",
    "table": "users",
    "vector": [0.1, 0.2, 0.3],
    "top_k": 5
})
```

### 5.5 全文检索

使用 `query` 操作并传入 `query_text` 参数触发 BM25 检索：

```python
result = db.execute({
    "operation": "query",
    "table": "articles",
    "query_text": "Rust 异步编程",
    "top_k": 5
})
```

### 5.6 混合检索

同时传入 `query_text` 和 `vector` 触发混合检索（BM25 + HNSW + RRF）：

```python
result = db.execute({
    "operation": "query",
    "table": "documents",
    "query_text": "Rust 异步运行时",
    "vector": [0.13, 0.44, 0.79],
    "top_k": 5,
    "rrf_k": 60
})
```

---

## 6. 处理结果

`execute()` 返回 Python 字典，结构如下：

```python
result = db.execute({"operation": "query", "table": "users"})

# 典型响应结构
{
    "status": "success",
    "operation": "query",
    "table": "users",
    "data": [
        {"id": 1, "name": "张三", "age": 25},
        {"id": 2, "name": "李四", "age": 30}
    ],
    "total": 2
}
```

```python
# 检查状态
if result.get("status") == "error":
    print(f"错误: {result.get('error')}")
else:
    for row in result.get("data", []):
        print(row)
```

---

## 7. 错误处理

```python
def safe_execute(db, request):
    """带错误处理的执行封装"""
    result = db.execute(request)

    if result.get("status") == "error" or "error" in result:
        error_msg = result.get("error", "未知错误")
        error_code = result.get("error_code", "UNKNOWN")
        print(f"[{error_code}] {error_msg}")

        # 根据 retryable 标志决定是否重试
        if result.get("retryable", False):
            print("可重试错误，等待后重试...")
            import time
            time.sleep(1)
            return db.execute(request)
        return None

    return result

# 使用
result = safe_execute(db, {
    "operation": "query",
    "table": "nonexistent_table"
})
```

### 常见错误码

| 错误码 | 说明 | 可重试 |
|:---|:---|:---|
| `TABLE_NOT_FOUND` | 表不存在 | ❌ |
| `FIELD_NOT_FOUND` | 字段不存在 | ❌ |
| `DUPLICATE_KEY` | 主键冲突 | ❌ |
| `ENGINE_ERROR` | 引擎内部错误 | ✅ |
| `TIMEOUT` | 执行超时 | ✅ |

---

## 8. 向量数据操作

### 8.1 插入向量

```python
# 插入带向量的记录
db.execute({
    "operation": "insert",
    "table": "documents",
    "data": {
        "id": 1,
        "title": "Rust 教程",
        "embedding": [0.12, 0.45, 0.78, 0.23]  # 128 维向量（此处简化）
    }
})
```

### 8.2 向量搜索

```python
# 使用 query 操作进行向量搜索
result = db.execute({
    "operation": "query",
    "table": "documents",
    "vector": [0.13, 0.44, 0.79, 0.21],
    "top_k": 10,
    "score_threshold": 0.8  # 只返回相似度 > 0.8 的结果
})

for doc in result.get("data", []):
    print(f"{doc['title']} (score: {doc.get('score', 'N/A')})")
```

### 8.3 配合 Embedding 模型

```python
# 实际使用时，先用 Embedding 模型将文本转为向量
# from sentence_transformers import SentenceTransformer
# model = SentenceTransformer('all-MiniLM-L6-v2')

def search_by_text(db, table, query_text, top_k=5):
    """文本 → 向量 → 搜索"""
    # query_vector = model.encode(query_text).tolist()  # 实际调用
    query_vector = [0.1] * 128  # 示例占位

    return db.execute({
        "operation": "query",
        "table": table,
        "vector": query_vector,
        "top_k": top_k
    })
```

!!! tip "向量维度一致性"
    插入和查询的向量维度必须与 Schema 中 `Vector(dim)` 的 `dim` 一致，否则报错。

---

## 9. 性能优化技巧

### 9.1 批量插入

```python
# ❌ 慢：循环单条插入
for item in items:
    db.execute({"operation": "insert", "table": "t", "data": item})

# ✅ 快：一次性批量插入
db.execute({"operation": "insert", "table": "t", "data": items})
```

!!! info "批量插入性能"
    批量插入可达 **>1M ops/s**，而循环单条插入因每次都有 JSON 序列化和 FFI 调用开销，吞吐会降低 10-50 倍。

### 9.2 减少 FFI 往返

每次 `execute()` 都涉及 Python → ctypes → Rust 的 FFI 调用。尽量用批量操作减少往返次数：

```python
# ❌ N 次 FFI 调用
for user_id in user_ids:
    db.execute({"operation": "query", "table": "users", "filters": {"id": user_id}})

# ✅ 1 次 FFI 调用（使用范围过滤批量查询）
db.execute({
    "operation": "query",
    "table": "users",
    "filters": {"id": {">=": min(user_ids), "<=": max(user_ids)}},
    "page": 1,
    "page_size": len(user_ids)
})
```

### 9.3 复用连接

`PksDb` 实例创建后应复用，不要每次操作都新建：

```python
# ✅ 全局单例
db = PksDb()

def get_user(user_id):
    return db.execute({"operation": "query", "table": "users", "filters": {"id": user_id}})
```

---

## 10. 完整示例

```python
from pksdb import PksDb

def main():
    # 1. 初始化
    db = PksDb()

    # 2. 建表
    db.create_table({
        "table_name": "articles",
        "fields": [
            {"name": "id", "field_type": "i64", "primary_key": True},
            {"name": "title", "field_type": "string"},
            {"name": "content", "field_type": "string"},
            {"name": "embedding", "field_type": "vector", "dimension": 128},
            {"name": "views", "field_type": "i64"},
        ],
        "relations": {}
    })

    # 3. 批量插入
    db.execute({
        "operation": "insert",
        "table": "articles",
        "data": [
            {"id": 1, "title": "Rust 入门", "content": "所有权与借用", "embedding": [0.1]*128, "views": 100},
            {"id": 2, "title": "数据库设计", "content": "索引与查询优化", "embedding": [0.2]*128, "views": 200},
        ]
    })

    # 4. 全文搜索（query + query_text）
    result = db.execute({
        "operation": "query",
        "table": "articles",
        "query_text": "Rust",
        "top_k": 5
    })
    print(f"搜索到 {len(result.get('data', []))} 篇文章")

    # 5. 向量搜索（query + vector）
    result = db.execute({
        "operation": "query",
        "table": "articles",
        "vector": [0.15]*128,
        "top_k": 3
    })
    for art in result.get("data", []):
        print(f"  {art['title']} (阅读量: {art['views']})")

if __name__ == "__main__":
    main()
```

---

## 下一步

- [Rust API 使用](rust-api.md) — 构建高性能原生应用
- [Schema 定义](schema.md) — 完整的字段类型和表设计参考
- [AI Agent 记忆系统案例](../examples/ai-agent.md) — Python 完整实战案例
