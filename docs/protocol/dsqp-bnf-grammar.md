# DSQP 协议 BNF 范式定义

## 概述

本文档使用扩展巴科斯范式（EBNF）定义 PKS-DB DSQP（Dynamic Static Query Protocol）协议的形式化语法规范。

---

## 核心语法规则

### 字面量定义

```
<identifier> ::= <letter> { <letter> | <digit> | "_" }
<string> ::= '"' { <character> | <escape_sequence> } '"'
<number> ::= <digit> { <digit> }
<boolean> ::= "true" | "false"
<null> ::= "null"
```

### 基础类型

```
<json_value> ::= <object> | <array> | <string> | <number> | <boolean> | <null>
<object> ::= "{" [ <string> ":" <json_value> { "," <string> ":" <json_value> } ] "}"
<array> ::= "[" [ <json_value> { "," <json_value> } "]"
```

---

## 协议请求结构

```
<dsqp_request> ::= '{' "operation": ' <operation> ',' "table": ' <table>
                   [ ',' "filters": ' <filters> ]
                   [ ',' "data": ' <data> ]
                   [ ',' "pagination": ' <pagination> ]
                   [ ',' "sort": ' <sort> ]
                   [ ',' "fields": ' <fields> ]
                   [ ',' "idempotency_key": ' <idempotency_key> ]
                   [ ',' "filter_id": ' <filter_id> ]
                   [ ',' "query_text": ' <query_text> ]
                   [ ',' "rrf_k": ' <rrf_k> ]
                   [ ',' "since": ' <since> ]
                   [ ',' "ttl": ' <ttl> ]
                   [ ',' "vector_params": ' <vector_params> ]
                   [ ',' "steps": ' <steps> ]
                   [ ',' "compensations": ' <compensations> ]
                   [ ',' "error_policy": ' <error_policy> ]
                   '}'
```

### 核心字段

```
<operation> ::= <operation_name>
<operation_name> ::= "select" | "insert" | "upsert" | "update" | "delete"
                  | "bulk_insert" | "bulk_upsert" | "aggregate"
                  | "vectorsearch" | "textsearch" | "hybridsearch"
                  | "observe" | "actuate" | "subscribe" | "remember" | "recall" | "forget"
                  | "saga" | "pipeline" | "call"
                  | "begin" | "commit" | "rollback"
                  | "dedup_check" | "dedup_find"
                  | "graph_add_edge" | "graph_query_edge" | "graph_query_degree" | "graph_top_nodes"
                  | "graph_match" | "graph_khop" | "graph_shortest_path" | "graph_pagerank"
                  | "alt_index_build" | "alt_index_lookup" | "alt_index_stats"
                  | "camal_tune" | "camal_status"
                  | "kg_add_triple" | "kg_query" | "kg_path_query" | "kg_transitive_closure" | "kg_forward_reason" | "kg_stats"
                  | "columnar_create" | "columnar_insert" | "columnar_scan" | "columnar_aggregate" | "columnar_filter"
                  | "auto_embed_config" | "auto_embed_status" | "auto_embed"
                  | "graph_rag_insert" | "graph_rag_search" | "graph_rag_communities" | "graph_rag_batch_search"
                  | "diskann_search" | "backup" | "restore"
                  | "vector_compact" | "vector_range_search" | "dedup_vector"
                  | "batch_vector_search" | "vector_merge" | "vector_stats"
                  | "create_view" | "drop_view" | "query_view"
                  | "drop_table" | "metrics" | "admin"
                  | "spatial_search" | "spatial_knn" | "spatial_build_index" | "spatial_persist"

<table> ::= <identifier>
```

---

## 过滤条件语法

```
<filters> ::= '{' <filter_entry> { ',' <filter_entry> } '}'

<filter_entry> ::= <field_name> ':' <filter_operation>

<field_name> ::= <identifier>

<filter_operation> ::= <primitive_operation> | <logical_operation>

<primitive_operation> ::= '{' '$eq': ' <json_value> '}'
                        | '{' '$gt': ' <number> '}'
                        | '{' '$gte': ' <number> '}'
                        | '{' '$lt': ' <number> '}'
                        | '{' '$lte': ' <number> '}'
                        | '{' '$ne': ' <json_value> '}'
                        | '{' '$like': ' <string> '}'
                        | '{' '$in': ' <array> '}'
                        | '{' '$nin': ' <array> '}'

<logical_operation> ::= '{' '$or': ' <operation_array> '}'
                       | '{' '$and': ' <operation_array> '}'
                       | '{' '$not': ' <filter_operation> '}'

<operation_array> ::= '[' <filter_operation> { ',' <filter_operation> } ']'
```

### 过滤器示例

```
# 等值过滤
"{ 'status': { '$eq': 'active' } }"

# 范围过滤
"{ 'age': { '$gte': 18, '$lte': 65 } }"

# 数组包含
"{ 'tags': { '$in': ['premium', 'vip'] } }"

# 逻辑组合
"{ 'status': { '$eq': 'active' }, 'level': { '$gte': 10 } }"
```

---

## 数据操作语法

```
<data> ::= <data_object> | <data_array>

<data_object> ::= '{' <field_assignment> { ',' <field_assignment> } '}'
<data_array> ::= '[' <data_object> { ',' <data_object> } ']'

<field_assignment> ::= <field_name> ':' <json_value>
```

---

## 分页语法

```
<pagination> ::= '{' "limit": ' <limit> [ ',' "offset": ' <offset> ] '}'

<limit> ::= <number>
<offset> ::= <number>
```

---

## 排序语法

```
<sort> ::= '[' <sort_field> { ',' <sort_field> } ']'

<sort_field> ::= '{' "field": ' <field_name> ',' "direction": ' <sort_direction> '}'

<sort_direction> ::= "asc" | "desc"
```

---

## 字段投影语法

```
<fields> ::= '[' <field_name> { ',' <field_name> } ']'
```

---

## 幂等键语法

```
<idempotency_key> ::= <string>
<filter_id> ::= <string>
```

---

## 向量搜索语法

```
<vector_params> ::= '{' "vector_normalized": ' <vector_data>
                    [ ',' "top_k": ' <top_k> ]
                    [ ',' "score_threshold": ' <score_threshold> ]
                    [ ',' "vector": ' <vector_data> ]
                    '}'

<vector_data> ::= '[' <number> { ',' <number> } ']'
<top_k> ::= <number>
<score_threshold> ::= <number>
```

---

## 事务操作语法

```
<steps> ::= '[' <saga_step> { ',' <saga_step> } ']'

<saga_step> ::= '{' "step_name": ' <identifier> ','
                   "operation": ' <dsqp_request> ','
                   [ '"compensation": ' <dsqp_request> ]
                   '}'

<compensations> ::= '{' <step_name> ': ' <saga_step> { ',' <step_name> ': ' <saga_step> } '}'
```

---

## 时间相关语法

```
<since> ::= <timestamp>
<timestamp> ::= <number>

<ttl> ::= <number>
```

---

## 完整请求示例

### SELECT 查询

```json
{
  "operation": "select",
  "table": "users",
  "filters": {
    "status": { "$eq": "active" },
    "age": { "$gte": 18 }
  },
  "pagination": {
    "limit": 10,
    "offset": 0
  },
  "sort": [
    {
      "field": "created_at",
      "direction": "desc"
    }
  ]
}
```

### INSERT 操作

```json
{
  "operation": "insert",
  "table": "users",
  "data": {
    "name": "Alice",
    "email": "alice@example.com",
    "age": 30
  }
}
```

### VECTORSEARCH 操作

```json
{
  "operation": "vectorsearch",
  "table": "embeddings",
  "vector": [0.1, 0.2, 0.3, 0.4],
  "top_k": 10,
  "score_threshold": 0.8
}
```

### SAGA 事务

```json
{
  "operation": "saga",
  "table": "orders",
  "steps": [
    {
      "step_name": "create_order",
      "operation": {
        "operation": "insert",
        "table": "orders",
        "data": {
          "customer_id": 123,
          "total": 100.0
        }
      },
      "compensation": {
        "step_name": "rollback_order",
        "operation": {
          "operation": "delete",
          "table": "orders",
          "filters": {
            "customer_id": { "$eq": 123 }
          }
        }
      }
    }
  ]
}
```

---

## 协议响应结构

```
<dsqp_response> ::= '{' "status": ' <status> ',
                    [ '"rows": ' <rows> ]
                    [ '"message": ' <message> ]
                    [ '"error": ' <error> ]
                    [ '"execution_time_us": ' <execution_time_us> ]
                    [ '"warnings": ' <warnings> ]
                    '}'

<status> ::= "success" | "error"
<rows> ::= '[' <json_object> { ',' <json_object> } ']'
<message> ::= <string>
<error> ::= <error_code>
<execution_time_us> ::= <number>
<warnings> ::= '[' <warning> { ',' <warning> } ']'
```

---

## 错误码定义

```
<error_code> ::= "VALIDATION_ERROR" | "CAPACITY_EXCEEDED" | "NOT_FOUND"
                | "ALREADY_EXISTS" | "CONFLICT" | "INTERNAL_ERROR"
                | "RATE_LIMIT_EXCEEDED" | "FILTER_PARSE_ERROR"
                | "OPERATION_NOT_SUPPORTED"
```

---

## 字符编码

所有字符串字段使用 UTF-8 编码，支持 Unicode 字符。

---

## 版本演进

- **v0.5**: 基础 CRUD 操作
- **v1.5**: 向量搜索、图查询支持
- **v4.1**: 列存引擎、AutoEmbedding、GraphRAG 支持
- **当前**: v4.1+，保持向后兼容性

---

## 安全限制

### 数据大小限制

```
MAX_DATA_SIZE ::= 16 * 1024 * 1024  ; 16MB
MAX_VALUE_NODES ::= 100000
MAX_FILTER_DEPTH ::= 32
```

### 速率限制

```
MAX_REQUESTS_PER_MINUTE ::= 1000
```

### 结果集限制

```
ABSOLUTE_MAX_LIMIT ::= 1000000  ; 100万条记录
```

---

**文档版本**: v1.0  
**最后更新**: 2026-07-16  
**维护者**: PKS-DB Protocol Team  
**参考实现**: src/protocol/*.rs