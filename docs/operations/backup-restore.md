# 备份与恢复

> PKS-DB 支持全量数据库备份与恢复。v3 格式，SM3 完整性校验。

---

## 概述

PKS-DB 备份使用 `.pksb` 二进制格式（version 3），覆盖：

- 向量索引
- 实体数据（行数据）
- KV 数据（Bitcask）
- 知识图谱三元组
- 文本去重索引
- 图流边

---

## backup — 创建备份

对话：_"备份当前数据库到 ./backup/20260626.pksb"_

```json
{
  "operation": "query",
  "table": "_system",
  "action": "backup",
  "backup_path": "./backup/20260626.pksb"
}
```

或通过 MCP `admin` 工具：

```json
{
  "action": "backup",
  "params": {"path": "./backup/20260626.pksb"}
}
```

**响应**：

```json
{
  "status": "success",
  "data": {
    "tables": 8,
    "vectors": 150000,
    "path": "./backup/20260626.pksb",
    "entities": 250000,
    "kv_rows": 500000,
    "kg_triples": 12000,
    "text_tables": 3,
    "graph_edges": 4500
  }
}
```

### 备份流程

1. 触发 `storage.flush()` 确保所有数据落盘
2. 原子写入临时文件
3. 写入 `.pksb` 格式二进制数据（表头 + 向量段 + 实体段 + KV段 + KG段 + 文本段 + 图流段）
4. 追加 SM3 校验和（32 字节）
5. 成功后将临时文件 rename 为目标路径

---

## restore — 恢复备份

对话：_"从 ./backup/20260626.pksb 恢复数据库"_

```json
{
  "operation": "query",
  "table": "_system",
  "action": "restore",
  "backup_path": "./backup/20260626.pksb"
}
```

或通过 MCP `admin` 工具：

```json
{
  "action": "restore",
  "params": {"path": "./backup/20260626.pksb"}
}
```

### 恢复流程

1. 读取 `.pksb` 文件
2. 验证 SM3 校验和（不匹配则拒绝恢复）
3. 逐段恢复：向量 → 实体 → KV → 知识图谱 → 文本索引 → 图流边

> **安全提示**：恢复会覆盖当前数据。建议先备份当前状态再恢复。

---

## 二进制格式（.pksb v3）

```
┌─────────────────────────┐
│  魔数 (4 bytes): "PKSB" │
│  版本 (4 bytes): 3      │
│  表数量 (4 bytes)       │
├─────────────────────────┤
│  表段 × N               │
│  ├─ 表名 (len+str)      │
│  ├─ 维度 (4 bytes)      │
│  ├─ 向量数 (4 bytes)    │
│  └─ 向量段              │
│     ├─ id (u64)         │
│     ├─ 向量 (f32×dim)   │
│     └─ meta (len+bytes) │
├─────────────────────────┤
│  实体段                  │
│  KV段                    │
│  知识图谱段              │
│  文本去重索引段           │
│  图流索引段              │
├─────────────────────────┤
│  SM3 校验和 (32 bytes)   │
└─────────────────────────┘
```

---

## 与 Bitcask 的关系

Bitcask 引擎自行处理 KV 持久化（flush + open_path），备份只记录表名引用，不重复备份 Bitcask 内部文件。
