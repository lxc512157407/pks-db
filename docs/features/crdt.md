# CRDT 多副本

无冲突复制数据类型，支持多 Agent 共享数据。

**源码**: `crates/pks-bitcask/src/crdt.rs`（合并语义见同目录 `crdt_merge.rs`）

## 数据结构

| 类型 | 用途 | 合并语义 |
|:---|:---|:---|
| G-Counter | 增长计数器 | 取各副本最大值求和 |
| LWW-Register | 值寄存器 | 时间戳大的胜出 |
| OR-Set | 集合 | 可观察移除（add-wins） |
| VectorClock | 因果追踪 | 取各副本最大值 |

## 论文

ICLP'26 - A Datalog Framework for CRDTs (arXiv:2605.31569)
