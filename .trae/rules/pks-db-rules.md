# PKS-DB 项目规则

## 核心原则

### 1. 禁止重复造轮子
- ✅ 使用自研 Bitcask 引擎的存储能力（参考 emdb 设计）
- ✅ 使用 moka 提供的缓存能力
- ✅ 使用 DSQP 协议的标准操作
- ❌ 不要自己实现事务管理器（框架已提供批量事务）
- ❌ 不要修改 DSQP 协议核心结构
- ❌ 不要引入 C/C++ 依赖（保持纯 Rust）

### 2. DSQP 协议优先
- 所有数据库操作必须通过 DSQP v0.5 协议
- filters/fields 使用多表格式（key=表名）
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
├── roadmap.md             # 优化路线图
├── ROADMAP1.md            # 全阶段技术审计报告
├── TRANSACTION_DESIGN.md  # 事务设计文档
├── DSQP_V05_DESIGN.md     # DSQP v0.5 协议设计
├── dsqp.md                # DSQP v0.5 协议规范
├── development-status.md  # 开发状态总览
├── storage-comparison.md  # 存储引擎对比
└── emdb.md                # emdb 技术文档（参考）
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
