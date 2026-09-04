# 安全沙箱

多租户 AI Agent 操作级安全控制。

**源码**: `crates/pks-storage/src/sandbox.rs`

## 控制维度

| 维度 | 说明 |
|:---|:---|
| 操作白名单 | 限制 Agent 可执行的操作 |
| 表级权限 | 限制 Agent 可访问的表 |
| QPS 限制 | 防止 Agent 滥用 |
| 行级过滤 | 自动注入数据隔离条件 |
