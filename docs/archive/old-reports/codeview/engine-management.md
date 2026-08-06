# PKS-DB Engine管理层代码审查报告

**审查日期**：2026-07-16  
**审查方式**：Agent完整源码阅读  
**审查范围**：src/engine全部14个文件（4490行）

---

## 模块概要

**代码规模**：14个文件，4490行（7个源文件 + 7个测试文件）

**架构特点**：
- **Builder + 门面模式**：PksDb核心门面，PksDbBuilder启动期构建
- **实例级隔离**：用Arc共享的实例级管理器替代全局静态状态
- **热切换配置**：ConfigHolder基于ArcSwap的无锁配置更新
- **防御性编码**：路径穿越防护、catch_unwind保序等

---

## 严重问题（2个）

### ⛔ C1. 【Saga日志目录未设置】事务持久化静默失效
**位置**：`config.rs:85-92` vs `mod.rs:89`

**问题**：
- `from_components`（open_path路径）调用`.with_saga_journal_dir_opt(persist_dir.clone())`
- `open_with_config`构造executor时**漏调**该方法
- `DsqpExecutor::new`的`saga_journal_dir`默认为`None`

**后果**：
- 通过`open_with_config`打开的持久化数据库，Saga事务日志**不会落盘**
- 崩溃后分布式事务无法恢复 → **数据完整性风险**

**复现**：用`open_with_config`打开数据库 → 执行Saga → 崩溃 → 重启 → Saga无法恢复

**根因**：两条打开路径各自手工拼装executor，配置项已发生漂移

---

### ⛔ C2. 【恢复未注册表句柄】重启后表句柄丢失
**位置**：`mod.rs:161` vs `mod.rs:214`

**问题**：
- `recover_from_disk`直接调用`self.storage.create_table(&e)`
- **未调用**`self.register_table_handle(e)`
- 正常`create_table`路径会注册

**后果**：
- 持久化库reopen后，`get_table_handle("既有表")`全部返回`None`
- 所有依赖TableHandle的表级存储/索引/统计组合**在生产路径中失效**
- 静默的功能降级，很难被测试发现

**复现**：持久化库 → 执行drop_table → reopen → 所有表句柄丢失

**根因**：恢复路径遗漏注册步骤

---

## 重要问题（3个）

### H1. 【两条构造路径重复】已成漂移温床
**位置**：`mod.rs:55-103` vs `config.rs:65-136`

**问题**：
- 两处各自手工拼装7-8个`with_*`调用
- 已漂移出C1（saga journal）和embed配置两项差异
- 未来每新增一个实例级管理器都必须双写，漏一处就是静默bug

**修复建议**：
- 统一到单一构造函数
- 让`open_with_config`走builder
- 或让`from_components`接受可选config+embed

**风险**：可维护性隐患，未来新bug的温床

---

### H2. 【清理遗漏】句柄泄漏
**位置**：`mod.rs:287-306`

**问题**：
- `clear_all_schemas`清空entity_graph/relation_graph/plan_cache/持久化schema
- **遗漏了**`self.table_handles`这个DashMap
- 清空schema后，stale`Arc<TableHandle>`仍残留在map中

**后果**：
- 状态不一致
- 指向已失效schema的句柄仍在使用
- 可能导致悬垂指针和数据不一致

---

### H3. 【孤儿测试】746行/31个测试从不编译
**位置**：`mod.rs:549-566`未注册`round34_engine_boundary_tests`

**问题**：
- 该文件含31个有价值的边界测试
- 因未接线而**从不运行**
- 包括并发表操作、Drop行为、路径穿越防护等

**后果**：
- H2等问题本可被测试捕获
- 覆盖率虚高，实际保护不足

**修复**：立即接线到`mod.rs`

---

## 中等问题（6个）

### M1. 【配置非原子应用】无回滚
**位置**：`config.rs:158-163, 174-213`

**问题**：
- `apply_config`顺序执行3个`set_*`
- 若第2个失败，存储后端已部分更新，但`config_holder`仍存旧值
- 无回滚机制

**后果**：
- `export_config()`返回的快照与存储实际参数不一致
- 配置半生效状态

---

### M2. 【config_holder恒为default】观测歧义
**位置**：`mod.rs:98`

**问题**：
- `from_components`用`ConfigHolder::default()`
- 即使pks.toml存在，config_holder仍是全默认
- `export_config()`对非storage-getter字段返回默认值而非实际值

**后果**：
- "配置生效但导出说没生效"的观测歧义

---

### M3. 【死代码】delete_entity_schema
**位置**：`entity_persist.rs:189-233`

**问题**：
- 实现"删除单表schema文件"
- 实际持久化模型是单一`entity_graph.json`
- `drop_table`用的是`save_entity_graph`整体覆盖
- **从未被生产代码调用**

**后果**：
- 误导维护者
- 与实际模型不符

---

### M4. 【Drop中flush】风险
**位置**：`mod.rs:537-547`

**问题**：
- Drop里做IO + 获取多个锁
- 若在panic unwind中调用，存在阻塞/二次panic风险
- flush失败仅log，数据静默丢失

**建议**：
- 提供显式`close()`/`shutdown()`
- Drop仅作兜底

---

### M5. 【批处理无限流】无并发上限
**位置**：`mod.rs:408-463`

**问题**：
- 对每个请求`spawn_blocking`
- N请求 = N个阻塞线程
- 大批量（如1万）会瞬间拉满tokio线程池

**修复**：加Semaphore限流或分块

---

### M6. 【启动全表扫描】OOM风险
**位置**：`mod.rs:166-183`

**问题**：
- `auto_id.dat`缺失时，对每张表`SELECT *`全量加载
- 大表场景启动OOM/缓慢

**建议**：
- 存储层提供`max_id(table)`下推接口
- 避免全量物化

---

## 低严重度问题（4个）

### L1. 【探针对等性不一致】
**位置**：`validate_pipeline_components`

- builder路径执行
- `open_with_config`路径不执行
- 启动探针行为不对等

---

### L2. 【审计错误处理】不一致
**位置**：`mod.rs`

- `create_table`/`drop_table`传播审计错误（`?`）
- `clear_all_schemas`用`let _ =`吞掉

---

### L3. 【AUTO_ID语义】全局max跨表
**位置**：`mod.rs:152`

- `mx`在所有表间取全局最大
- 若AUTO_ID是按表语义，小表id会跳到全局max
- 需确认语义是否符合设计

---

### L4. 【注释重复】噪声
**位置**：`mod.rs:288-289`

- 同一句重复两遍

---

## 测试覆盖评估

### 覆盖良好
- ConfigHolder并发/原子语义
- config热切换roundtrip
- entity_persist读写回环与损坏路径
- Bitmap边界
- proptest不变量覆盖

### 覆盖缺口
- **两条打开路径对等性零测试** → C1/C2长期潜伏
- **clear_all_schemas不验证table_handles/storage残留** → H2无测试
- **持久化reopen后get_table_handle无断言** → C2无测试
- **round34的31个测试因孤儿状态全部不生效** → H3
- **错置测试**：`ffx_engine_boundary_tests`/`svfusion_engine_tests`实际测的是execution和storage，与engine无关

---

## 总体评价

**评分**：**13/20 ⭐⭐⭐⭐**（良好）

### 优点
1. **架构方向正确且成熟**：
   - 实例级隔离设计（P4.R1/S-3/D1/D3）系统性地用Arc共享实例级管理器替代全局静态状态
   - ArcSwap让配置读路径无锁
   - 原子持久化、防御性并发编码达到生产级意识

2. **问题响应速度快**：
   - 代码中大量F1~F12/B46~B56注释表明经过多轮bug修复打磨

### 不足
1. **核心可维护性隐患**：
   - **两条数据库打开路径的构造代码重复**
   - 已产出两个严重bug（C1 saga、C2 TableHandle）
   - 是未来新bug的温床

2. **测试覆盖有缺口**：
   - 孤儿测试文件未接线
   - 双路径对等性零测试

### 与顶级开源项目标准对比

| 维度 | PKS-DB Engine | 顶级标准 | 差距 |
|------|---------------|---------|------|
| **架构设计** | 实例级隔离优秀 | 相当 | 无 |
| **并发安全** | ArcSwap/原子操作 | 相当 | 无 |
| **可维护性** | 双路径重复 | 单一构造路径 | 中 |
| **测试覆盖** | 良好但有缺口 | 全面 | 小 |
| **防御性编码** | 路径防护等 | 相当 | 无 |

---

## 修复优先级

### 立即修复（P0）- 上线前必须
1. **C1**：`open_with_config`添加saga_journal_dir设置
2. **C2**：`recover_from_disk`注册表句柄

### 短期修复（P1）- 本迭代内
3. **H1**：统一到单一构造路径
4. **H3**：接线`round34`孤儿测试
5. 补充双路径对等性回归测试

### 中期改进（P2）
6. M1：实现配置更新原子性和回滚
7. M5：批处理加并发限流
8. M4：提供显式shutdown接口

---

**特别警示**：C1和C2都是影响数据完整性的严重问题，必须在生产前修复。H1双路径重复是可维护性核心隐患，应优先解决。
