# BATCH-92：MERGE/UPDATE-FROM 约束旁路堵漏 + 矩阵 v2 勘误 + 引擎级 flake 取证

> 2026-10-19。三件事一批：①约束旁路修复（MERGE 四分支 + UPDATE...FROM，
> 主路径闸门对齐）；②traditional-feature-matrix.md v1 两项"硬缺口"定罪
> 撤销（CHECK/FK 强制其实早已落地，v1 穷尽搜索漏检）；③测试并行 flake
> 的完整证据链（pre-existing 引擎竞态，本案只取证不修，防掩埋）。

## 一、前置勘误：v1 矩阵两项"硬缺口"是误判（先于本案修复）

用户上轮拍板"下一切片 P0 = 约束强制（CHECK/FK 写路径钩子）"。动手前按
否定性断言纪律核验，**直接推翻前提**：

- **CHECK 强制已落地**：`select_core.rs` `enforce_row_constraints`
  （fail-closed：FALSE/NULL/不可求值一律拒；G-12 收编 ENUM/SET 值域）。
  接线：insert_main.rs / insert_upsert.rs / update_main.rs 三主路径 +
  BulkInsert（同走 execute_insert）。落地 commit 3e7ad0d3c（2026-09-30）。
- **FK 双侧已落地**：子表侧 `enforce_foreign_keys`（引用存在性 +
  MATCH FULL/Simple + NULL 豁免）；父表侧 `referential.rs` 整模块
  （ON DELETE/ON UPDATE 五动作：Restrict/NoAction/Cascade/SetNull/
  SetDefault，BFS 级联 + 自引用收敛 + 64 轮防环上限），接线 delete.rs /
  update_main.rs / insert_upsert.rs。落地 3e7ad0d3c + e314a9d2d（2026-10-07）。
- **v1 误判根因**：按类型名 `CheckConstraint`/`ForeignKeyConstraint` 搜
  executor 写路径零命中——实现走**字段消费**（`entity.checks`/
  `entity.foreign_keys`）+ **独立函数名**（`enforce_*`），类型名只在元数据
  定义处出现。这是"单关键词浅 grep"陷阱的又一实例（AGENTS.md 否定性断言
  五处穷尽纪律 ①③④⑤ 全部漏检的实证）。

处置：矩阵文档升 v2（撤销两项假缺口 + §五误判复盘 + 搜索面要求升级：
类型名之外必须扫字段消费形态/函数名形态/独立模块文件名/git log -S）。

## 二、本案主修复：MERGE 与 UPDATE...FROM 的约束旁路

误判撤销 ≠ 全绿——重新穷尽覆盖面挖出**真旁路**：router 层特化 DML 分支
直写 storage，绕过全部约束闸门：

| 分支 | 原状（route.rs） | 危害 |
|:---|:---|:---|
| MERGE NotMatched→INSERT | `storage.insert` 直写 | CHECK/FK/UNIQUE/ENUM 全不查 |
| MERGE Matched→Update（×2 处） | `storage.update` 直写 | 同上 + 父表侧 ON UPDATE 动作缺 |
| MERGE Matched/NotMatchedBySource→Delete（×2 处） | `storage.delete` 直写 | 父表侧 ON DELETE 动作缺（孤儿行） |
| UPDATE ... FROM | `storage.update` 直写 | 同 Update |

即 `MERGE INTO c USING u ... WHEN NOT MATCHED THEN INSERT` 可塞进违 FK
的行、`UPDATE p SET code=... FROM u` 可改掉被子表引用的键——与主路径
INSERT/UPDATE/DELETE 的强制强度不一致。

### 修法（主路径同口径，非新机制）

1. **executor 侧新增 `enforce_insert_constraints`**（select_core.rs）：
   insert_main 同口径抽出——UNIQUE（逐行对存储 + **批内去重**）→
   CHECK/ENUM 逐行 → FK 批量，供 router 旁路分支一次调用全套。
2. **referential 函数升 pub**：`enforce_referential_actions_on_delete/
   on_update`/`is_referenced_by_any`/`row_to_value_map` 原 pub(crate)，
   router（pks-datafusion crate）需跨 crate 调用；模块 `mod referential`
   → `pub mod`。
3. **route.rs 五分支接线**（均为**先全批验证再写入**，任一行违例零行落盘）：
   - INSERT 分支 → `enforce_insert_constraints`；
   - Update 分支 → 合并后完整行逐行 CHECK + FK 批量 + 父表侧 ON UPDATE；
   - Delete 分支 → 先收集待删父行 → `enforce_referential_actions_on_delete`
     （Restrict 违例整语句拒绝）→ 再删。

### 回归钉死

- merge_tests.rs +5：CHECK INSERT 拒（零行落盘）/ FK INSERT 拒 / CHECK
  UPDATE 拒（原值保持）/ RESTRICT DELETE 拒（父子行均未动）/ 合法路径防误伤。
- update_from_tests.rs +3：CHECK 拒 / RESTRICT 引用键改拒 / 合法路径防误伤。
- 既有套件无回归：merge 10/10、update_from 6/6、executor referential 8/8。

## 三、flake 根因定罪与根修（同日完成）

新测试并行（--test-threads=2）时 update_from 套件约 20% 失败。追凶链条
（探针 PROBE10→26 全部移除，此处留证据）：

### 定罪链

1. 失败签名：UPDATE 返回 `DataFusion(count=0)`（join 空）或断言行消失；
2. 最小复现：joins+rejects_fk 两测试并行 12/25（单跑 0%）；
3. `SELECT COUNT(*)`（键路径）=1 行 vs `SELECT *`（列直出）=0 行同刻并存；
4. engine 层索引正常（collect=1、for_each_entries=1）；
5. **PROBE23/26 定罪**：`read_value_at(offset) → Ok(None)`，fallback 处
   `ns-mismatch rec_ns=0/29283 expected=5/7 ptr=364/645`——**offset 处读到
   的是别的字节（Namespace frame/文本碎片）**：索引 ptr 与 journal 内容错位。

### 根因

`RegionManager::open_memory` 用 `Journal::open_memory()` = **临时文件 +
SyncPolicy::OnFlush**。OnFlush 模式 `append` 写 **batch_buf 缓冲**并返回
"将来位置"的 offset；**flush 前并发读该 offset 得到文件里的陈旧字节**
（auto_flush 只在 batch_max_bytes/count 阈值到达时触发——几行测试数据永不
触发；GC worker 的 sync 兜底间隔 ≥10s，测试 0.25s 内跑完赶不上）。
并行测试挪动时序，让 UPDATE 撞进"batch_buf 未 flush 窗口"→ 行读不到 →
join 空/行消失。**pre-existing**（open_memory 2026-09 前身即如此），本批
闸门调用（多 3 次 storage.get/scan）只是放大了暴露窗口。

### 根修（一行语义切换）

`PksEngine::open_memory` 内部改指向 `Self::open_ephemeral()`——
`RegionManager::open_ephemeral` + `Journal::open_ephemeral`
（**WriteBackend::Mem**，F9 语义：append 直写 Vec，写入即对读者可见）。
两构造器逐字段一致（next_ns_id/zone_map/camal/write_barrier 全同），
唯一差异是 journal backend——**内存库无崩溃恢复消费方（open_path 才有），
无语义损失**；副作用全是正面的：无临时文件/mmap/杀软扫描面，µs 级打开。

### 验证

- flake 对（4 测试 ×2 线程）：修复前 ~20%/轮失败 → **修复后 50/50 全绿**；
- merge_tests 10/10、executor referential 8/8 无回归；
- **pks-bitcask 全量 lib 1102/1102 绿**（442s）；
- pks-storage/pks-bitcask `cargo check --lib` 零错误
  （pks-storage 的 test cfg 有同事 WIP 预存编译错
  `pax_write_deep_value_column_tests.rs:203`，非本批文件）。

### 方法学翻车记录（重要）

libtest **多个位置参数过滤器只生效最后一个**——本案早期所有"多过滤器
配对实验"实际只跑了最后一个测试，得出"任一子集 0 失败"的**假结论**，
一度误导根因方向。重做必须用 `--skip` 组合并 `--list` 复核实际测试集。
另：`engine.get(table, &1i64.to_le_bytes())` 探针一度误判"index 丢条目"
——实际是 key 编码对拍口径未核实（应先用 collect 的 entries 拿真实 key
字节再 get）。**探针结论必须先验证探针自身口径**。

## 四、覆盖面终局确认

普通 DML（INSERT/UPDATE/DELETE）走 `translate_statement_to_dsqp_with_
schema`（route.rs:3199）→ `execute_async` → executor 主路径全闸门——
无旁路。TRUNCATE 在 router 层直清表（route.rs:3054）不查 FK——与 PG 的
TRUNCATE CASCADE 语义差异，属边缘语义非硬缺口（矩阵 v2 未列，此处留档）。

## 五、改动清单

- crates/pks-bitcask/src/bitcask/engine/open.rs：**open_memory 切 ephemeral 底座（根修）**
- crates/pks-executor/src/select/select_core.rs：+enforce_insert_constraints
- crates/pks-executor/src/referential.rs：四函数 pub(crate)→pub
- crates/pks-executor/src/lib.rs：mod referential→pub mod
- crates/pks-datafusion/src/router/route.rs：MERGE 四分支 + UPDATE-FROM 接线
- crates/pks-datafusion/src/router/merge_tests.rs：+5 测试
- crates/pks-datafusion/src/router/update_from_tests.rs：+3 测试
- docs/feature-inventory/traditional-feature-matrix.md：v2 勘误

## 复验命令

```bash
cargo test -p pks-datafusion --lib --features sql-compat merge_tests -- --test-threads=2
cargo test -p pks-datafusion --lib --features sql-compat update_from -- --test-threads=1
cargo test -p pks-executor --lib referential -- --test-threads=2
git grep -n "enforce_insert_constraints\|enforce_referential_actions" -- crates/pks-datafusion/
```
