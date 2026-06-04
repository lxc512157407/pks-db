# PKS-DB 项目规则

## 核心原则

### 1. 禁止重复造轮子
- ✅ 使用 emdb 提供的存储能力
- ✅ 使用 moka 提供的缓存能力
- ✅ 使用 DSQP 协议的标准操作
- ❌ 不要自己实现事务管理器
- ❌ 不要自己实现 B-tree 或 Hash 索引

### 2. DSQP 协议优先
- 所有数据库操作必须通过 DSQP 协议
- 不要直接操作底层存储引擎
- 保持协议的简洁性和 AI 友好性

### 3. 性能目标
- 点查延迟：<5μs
- 批量写入：>100万 ops/s
- 内存占用：<30MB

### 4. 代码规范
- 使用 `PksResult<T>` 处理错误
- 避免使用 `unwrap()` 和 `panic!()`
- 保持纯 Rust，不引入 C/C++ 依赖

## 事务模式

### 批量事务（默认）
```json
{
  "transaction": [
    { "operation": "update", "table": "accounts", ... },
    { "operation": "update", "table": "accounts", ... }
  ]
}
```

### 条件事务（规划中）
```json
{
  "type": "conditional",
  "spec": {
    "if": { "balance": { "$gte": 100 } },
    "then": { ... },
    "else": { ... }
  }
}
```

### Saga 补偿事务（规划中）
```json
{
  "type": "saga",
  "spec": {
    "steps": [
      { "do": { ... }, "undo": { ... } }
    ]
  }
}
```

## 文档规范

### 文档结构
```
docs/
├── ROADMAP.md           # 技术路线图
├── TRANSACTION_DESIGN.md # 事务设计文档
├── papers-2025-2026.md  # 论文研究
└── storage-comparison.md # 存储对比
```

### 文档格式
- 使用 Markdown 格式
- 包含清晰的章节结构
- 使用表格对比不同方案
- 包含代码示例

## 测试规范

### 单元测试
- 每个模块必须有对应的测试
- 测试覆盖率目标：>80%

### 性能测试
- 使用 criterion 进行基准测试
- 测试结果记录在 benches/ 目录
