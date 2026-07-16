# PKS-DB Saga事务模块代码审查报告

**审查日期**：2026-07-16  
**审查方式**：Agent完整源码阅读  
**审查范围**：Saga相关所有源文件

---

## 模块概要

**代码规模**：核心5个文件 + 相关代码
- `src/storage/saga/mod.rs` - 模块导出
- `src/storage/saga/context.rs` - 事务上下文（38行）
- `src/storage/saga/executor.rs` - Saga执行器+WAL（188行核心）
- `src/storage/saga/types.rs` - 类型定义
- `src/executor/pipeline/saga_ops.rs` - 执行编排（365行）

**架构特点**：
- Saga模式：顺序执行步骤 → 失败时逆序补偿
- WAL日志：postcard二进制序列化
- 补偿机制：每步骤可定义补偿操作

---

## 严重问题（6个致命缺陷）

### ⛔ C1. 【崩溃恢复未实现】仅有检测，无自动恢复
**位置**：`executor.rs:126` + `saga_ops.rs:14`

**问题**：
- `recover_incomplete`文档标注"用于崩溃恢复"
- 实际只在启动时检测，发现未完成Saga时**拒绝所有新Saga**
- **没有任何代码真正执行补偿重放或回滚**
- 错误信息："请先完成恢复后再执行新 saga" — 把恢复责任甩给运维

**后果**：崩溃后系统进入"拒绝所有新Saga"的软死锁状态，需人工编辑journal文件解锁

**复现**：任何执行中Saga崩溃 → 所有后续Saga被拒绝 → 系统不可用

---

### ⛔ C2. 【解析失败跳过补偿】违反Saga语义
**位置**：`saga_ops.rs:142`

```rust
let step_req = DsqpRequest {
    operation: Self::parse_operation(&step.operation)?,  // ← 失败直接 ?
    ...
};
```

**问题**：
- 若步骤N的`operation`字符串无法解析，前N-1步**已经成功执行并产生持久化副作用**
- 直接`?`返回Err，**不触发任何补偿**
- 与后续执行失败分支（会调用补偿）行为严重不一致

**后果**：客户端拼写错误的operation即可造成数据不一致

**复现**：提交包含错误operation名的Saga → 前续步骤执行成功但无补偿 → 数据不一致

---

### ⛔ C3. 【saga_id碰撞】完成标记串扰
**位置**：`saga_ops.rs:128-132`

```rust
let ts = SystemTime::now().duration_since(...).as_millis();
let saga_id = format!("saga_{}", ts);  // 毫秒时间戳
```

**问题**：
- 同一毫秒内启动两个Saga → 生成相同`saga_id`
- 由于`Arc<DsqpExecutor>`跨线程共享，并发请求触发同一毫秒启动**完全可能**
- 一个Saga调用`mark_saga_complete`时，`recover_incomplete`会把**同saga_id的另一仍在运行的Saga的所有步骤也标记为已完成**

**后果**：崩溃恢复判别依据被破坏，补偿逻辑失效

**修复**：`saga_id`应附加`instance_id` + 单调递增计数器或UUID

---

### ⛔ C4. 【补偿只恢复第一行】多行数据丢失
**位置**：`saga_ops.rs:306-320`

```rust
if let Some(arr) = snap.as_array() && let Some(first) = arr.first() {
    return (first.clone(), filters);  // 只取首行
}
```

**问题**：
- `capture_saga_snapshot`返回**全部受影响行**的数组
- 补偿时只恢复第一行，其余行的原始数据**永久丢失**

**后果**：update影响10行 → 补偿只恢复1行 → 其余9行原始数据丢失

**复现**：任何多行update/delete → Saga失败 → 补偿不完整 → 数据丢失

---

### ⛔ C5. 【并发写入交错损坏】journal文件损坏
**位置**：`executor.rs:104-107`

```rust
file.write_all(&len.to_le_bytes())?;   // 4字节
file.write_all(&encoded)?;             // N字节
```

**问题**：
- 两次`write_all`之间可被另一线程插入
- 同一`instance_id`的executor并发执行多个Saga会写同一journal
- 产生长度前缀与数据体错位的损坏记录

**后果**：journal损坏 → `recover_incomplete`解析失败 → 整个journal不可读 → C1死锁永久化

**修复**：组装成单个`Vec<u8>`一次`write_all`，或为每个journal加`Mutex`

---

### ⛔ C6. 【补偿失败】Saga子系统永久死锁
**位置**：`saga_ops.rs:227` + `292`

**问题**：
- 补偿失败会返回Err
- journal写入失败/步骤执行失败的补偿路径都通过`?`传播Err
- **后续`mark_saga_complete`被跳过** → Saga永远停留在"未完成"状态

**后果**：一个用户提交不可解析的compensation operation → 整个数据库Saga能力**永久瘫痪**（直到人工清理journal）

**复现**：提交错误补偿operation → 补偿失败 → Saga不完成 → 所有新Saga被拒绝

---

## 重要问题（5个）

### H1. TransactionContext未落地
**位置**：`context.rs`

**问题**：
- 注释承诺"承载隔离状态"
- **没有任何生产代码构造或持有TransactionContext**
- 所有中间状态散落在函数栈上
- 与`src/storage/wal/wal_manager.rs`的**同名但独立**类型混淆

**修复**：删除或真正接入

---

### H2. 快照-执行ABA竞态
**位置**：`saga_ops.rs:66-92`

**问题**：
- `capture_saga_snapshot`先Select，后执行update
- 两步之间无锁无事务
- 并发写入下，快照版本可能与实际修改版本不一致
- 补偿时用旧快照覆盖新数据 → **丢失更新**

**复现**：并发Saga执行 → 快照与实际修改版本不一致 → 补偿覆盖新数据

---

### H3. 崩溃窗口无法关闭
**位置**：`saga_ops.rs:159-188`

**问题**：
- 执行顺序：`execute`成功 → `write_journal_entry`
- 进程在两者之间崩溃 → 副作用已落盘但journal无记录
- 重放时该步对恢复逻辑不可见 → **孤儿数据**

**修复**：使用"先写intent/begin → 执行 → 写commit"的三阶段模式

---

### H4. 全局互斥粒度过粗
**位置**：`saga_ops.rs:14`

**问题**：
- `ensure_no_incomplete_saga`检查是TOCTOU模式
- 任意一个未完成Saga阻塞**所有新Saga**
- 无队列、无重试

**后果**：长事务进行中时，所有其他Saga请求被全部拒绝

---

### H5. upsert自动补偿削弱
**位置**：`saga_ops.rs:72-74` + `299` + `58`

**问题**：
- upsert若实际是insert → Select返回空 → 快照为None
- 补偿跳过，但`reverse_operation_for_snapshot`把upsert映射为Update
- 两者逻辑脱节

---

## 中等问题（3个）

### M1. total_steps语义误导
**位置**：`executor.rs:51-70`

- 5步Saga失败补偿3步后返回`total_steps: 8`
- 与"原始Saga步骤数"语义不符

---

### M2. JOURNAL_FILE_CACHE细节风险
**位置**：`executor.rs:19-20`

- Windows路径规范化的fallback行为
- 缓存永不淘汰 → 长期运行fd泄漏

---

### M3. 缺乏Saga级幂等键
**位置**：全局

- Saga层面无基于业务标识的去重
- 重放同一业务Saga会执行两次

---

## 四维度专项结论

| 维度 | 评级 | 关键结论 |
|------|------|----------|
| **补偿正确性** | ❌ 不达标 | C2解析失败不补偿；C4多行数据丢失；H5 upsert不补偿；H2快照ABA |
| **并发安全** | ❌ 不达标 | C5 journal交错损坏；C3 saga_id碰撞；H4无互斥；快照-执行非原子 |
| **崩溃恢复** | ❌ 严重不达标 | C1仅有检测无自动恢复；H3崩溃窗口无法闭合；C6补偿失败死锁 |
| **幂等性** | ⚠️ 部分达标 | 单步操作依赖底层幂等；Saga整体无幂等键；崩溃后无重放 |

---

## 修复优先级

### 立即修复（P0）- 上线前必须
1. **C2**：解析失败进入补偿分支（半小时）
2. **C3**：saga_id加instance_id+计数器（半小时）
3. **C6**：补偿解析失败不中断补偿（半小时）
4. **C4**：补偿恢复所有行（1小时）

### 短期修复（P1）- 本迭代内
5. **C5**：单次write_all+Mutex保护（1小时）
6. **C1**：实现自动恢复API（更大工程）

### 中期改进（P2）
7. H2：快照-执行原子化
8. H3：三阶段提交模式
9. H4：细化互斥粒度

---

## 总体评价

**原评分**：未评分（新模块）  
**新评分**：**6/20 ⭐⭐**（不及格）

**核心结论**：**Saga子系统在文档承诺与实际实现之间存在系统性差距**
- 并发隔离、崩溃恢复、TransactionContext三项均"声明已实现、实际未落地"
- 存在**6个可触发数据丢失或系统死锁的具体缺陷**
- **不能在生产环境使用**

**建议**：
1. **立即停止使用Saga功能**，直到C1-C6修复完成
2. 增加并发压力测试和崩溃恢复测试
3. 修复后重新审查确认正确性

---

**特别警示**：C2/C4/C6都可能导致**数据丢失**，C1/C5/C6可能导致**系统死锁**，属于生产级致命缺陷。
