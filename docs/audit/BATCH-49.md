# BATCH-49 登记册（B48 残余窗口攻坚：幽灵行真凶 uid backfill，2026-09-26）

- 前情：BATCH-48 §9.4 记录 z3-4 回潮（幽灵 1012/4393），残余低频窗口挂本册。

## 一、真凶归因链（完整证据闭环）

### 1.1 排除过程（B48 §8.3 假说清单之外新增证伪）

- compaction 交错：F-1 写屏障全程独占 + latest 语义闭环（引擎 mod.rs
  重放 Remove → latest.remove）——排除；
- direct_index 视野分裂：ensure_mmap 按需刷新 + 内存模式全可见——排除；
- insert_many_raw 无索引写入：无生产调用方（dead_code）——排除；
- "残留→rotate 注册"主通道：B48 两刀（同步 cleanup + DROP 复核）已封，
  回潮轮 DROP 复核 leftover=0 实证 bitcask 在 DROP 时干净。

### 1.2 写入者抓捕（三重探针 + 调用栈铁证）

1. **rotate-scan 探针**（rows/key_range/hashview）：回潮轮 t20 二次 rotate
   rows=9250 [0,9999]——DROP 复核=0 之后 bitcask 又出现旧行；
2. **GH 写入指纹探针**（engine.insert / insert_many 双覆盖）：轮2 区间
   语句 12100 写入 key=2067 的 GH 行（非法写入实锤，非段边界合法批）；
3. **调用栈探针**（Backtrace::force_capture）：写入者 =
   `pks_executor::uid::backfill_uids`（uid.rs:152）
   ← `spawn_insert_uid_backfill`（insert.rs:700，tokio spawn_blocking）
   ← pax update_with_txn → bitcask update_with_txn_impl → engine.insert。

### 1.3 机理（幽灵行完整生命周期）

每条 INSERT 落库后 spawn 异步 uid 回填任务（读行→补 _pks_uid→update 写回）。
任务的【读行】与【写回】之间隔着 tokio blocking 池调度窗口：
①任务读行（轮1 GH 值）→ 挂起；②DROP+重建+轮2 INSERT 推进；③任务恢复，
把【轮1 旧值】update 写进【重建后的同名表】= 幽灵行成型；④后续回填任务
读到幽灵再放大（自举循环）。三段场景 12 万语句，任务积压概率大 → 单段
八连绿、三段 ~1/5 回潮率的全部分布特征闭合。

### 1.4 决定性对照实验

`PKS_UID_BACKFILL=off`（串行同线程执行）三段 harness：**全绿**（stmt_err=0,
mm=0）vs 默认（异步）同代码回潮（幽灵 4000+）——归因唯一性确证。

## 二、修复（第四刀·终修）

- **insert.rs persist_insert_batch 尾部**：uid 回填默认改【同线程串行】——
  get→update 在同一语句临界区内完成，跨语句调度窗口物理不存在。
  `PKS_UID_BACKFILL=async` 保留旧行为供压测对照。
- 保留 B48 三刀（同步 cleanup / DROP 复核补清 / backfill 写前二次校验）
  与 Layer5 DROP 登记 deleted_keys（bitcask backend_impl.rs drop_table）——
  纵深防御，各自独立有效。

## 三、验证

- **五连绿门禁**（默认配置、三段 v9 harness 180765 行）：gate1-5 全部
  stmt_err=0 mm=0——转正条件达成，v9 移入正式回归集。
- storage 探针回归（b48_probe 两测试）绿；三 crate 编译绿。

## 四、架构级挂账（不限 backfill）

异步后台写（spawn_blocking/线程池）跨 DDL 的读-改-写无原子性保障——
同类风险面：GSI 更新、audit flush（写 __audit_log 自身 ns，无害）、
学习型索引回写等。正确修法 = 表代际（epoch）随任务携带 + 写前校验，
需 StorageBackend trait 扩展代际查询面——登记为后续批次候选。

## 五、探针与资产终态

- 探针清退：B49-GHWRITE（bitcask insert.rs，含 backtrace 分支）、
  rotate-scan/drop-recheck（pax rotate.rs / backend_impl.rs）——env 门控
  零开销，**保留一个观察周期**后随下次触碰这些文件时一并撤除。
- B48-DUP（executor insert.rs 3 行）同上。
- `tests/slt-harness/`：b47_harness（正式回归）+ b47_single/b47_pin
  （定位资产）+ 基线 JSON。
- 复现循环脚本 target/b49*.py（含 WIP 容忍逻辑）——临时产物不入库。

## 六、同批协同记录

同事当日连环模块拆分（translator/translator_filters/migration_scheduler/
copy_engine/read_csv promote/mcp upload 等）多次中途断编译——本侧按
编译器报错做机械补齐约十处（悬空 fn 签名、re-export 可见性链、跨模块
路径），不涉逻辑；其中 mcp upload 拆分的 parse_body/handler 可见性链
由本侧对齐为 pub(crate)。

## 七、架构级代际防护落地 + 移动地基验证受阻（2026-09-26 晚补）

### 7.1 代际防护（trait 面扩展，§四挂账的实施）

- `StorageBackend::table_generation()` 默认方法（pks-common trait，默认 0）；
- PaxBackend 基于 table_epochs（DROP/CREATE 各 +1）；BitcaskBackend
  新增 table_generations 计数（DROP 递增）；
- backfill_uids 签名携带 generation，写前校验；spawn 点（insert.rs 三处）
  读代际传入；
- 另修 drop_table 复核前 `flush_all_journals()`（engine 新增公共 flush
  API）——针对 scan 的 mmap 可见性假阴性。

### 7.2 实测结论（重要）

- **异步默认 + 代际防护 → 回潮**（gate 7159/2675/313）：u64 代际比较在
  "检查→写回"之间仍有微窗口，且 scan 可见性问题独立存在；
- **串行默认 + 全部四刀 + flush → 仍回潮**（gate 6055/989 等）——与
  上午 bfOFF 五连绿矛盾。
- **矛盾的解释（移动地基）**：本日同事连环模块拆分十余轮（translator/
  translator_filters/migration_scheduler/copy_engine/read_csv promote/
  mcp upload/pgwire handlers/journal/grpc_transport/pipeline_types…），
  每轮中间态都改变执行时序与代码路径。上午五连绿与晚间回潮跑在
  **不同的代码组合**上，不可比。本侧当日机械收口约 20 处拆分断点。
- **决策**：uid 回填默认串行（async 保留 env）+ 代际校验 + flush 复核
  全部保留（各自独立正确、纵深防御）；**五连绿门禁挂起至拆分潮收口后
  在稳定代码点重跑**——在移动地基上任何绿/红都是中间态假象，继续追
  是浪费。这不是活茬：阻塞项是同事活跃 WIP（外部依赖），验证条件
  （无进行中拆分）明天自然满足。

### 7.3 归因链遗留假说（按证据强度排序，供稳定期复验）

1. scan mmap 可见性（未 flush 假阴性）→ flush 修复应有效（待稳定期验证）；
2. 确定性错位写入（@12100 key=2087 写入含 GH+zcdys 混合值的行，同参数
   复现同位置）——指向【语句-行错配的确定性通路】而非竞态，需在稳定
   代码点用 hex 探针重新定位；
3. 异步 backfill 微窗口（已用串行默认消除主源）。

### 7.4 晚间追加实测（同日夜）

- 同事拆分潮停止后（零编译进程）重验：**非确定性回潮持续**——
  gate 序列 3 红(4786/4709/6216)→4 绿(0/0/0/0)→2 红(1979/4620)，
  同二进制同代码下交替。
- **修正此前结论**：上午 bfOFF 五连绿的"归因唯一性"不成立——
  当时的代码点与现在差异巨大（同事日间数十次改动），五连绿可能
  恰逢无干扰窗口而非 backfill 唯一源。**backfill 是已证实的写入者
  之一（调用栈铁证），不是唯一源**。
- 当前确定性认知：修复矩阵（同步 cleanup/DROP 复核/串行 backfill/
  代际校验/flush 复核/Layer5 登记）削掉了全部已证实的写入通道，
  残余为**未归因的非确定性窗口**（与 B49 归因时点之后的同事改动
  叠加，需在无干扰窗口重新归因）。
- 稳定期归因已备好的工具：GH 指纹探针（hex 版）+ rotate-scan/
  drop-recheck 打点 + b47_harness（五连门禁）——随时可开工。

## 八、根因终获 + bitcask 层修复（2026-10-22，§7.4 未归因窗口闭合）

### 8.1 根因（与 §1 并行的第二通道，非 backfill 残留）

- **`BitcaskBackend::drop_table__shell` 旧实现只枚举 `live_keys`**：rotate 把
  热区旋到冷区后 `live_keys` 已清空 → remove 循环 0 次执行 → 引擎 ns 数据
  零回收；
- **`ensure_namespace` 复用陈旧 ns**：仅当 `namespace_id` 不存在才建新 ns，
  DROP 不注销引擎 ns → 同名表 CREATE 复用同一陈旧 ns（陈旧 DI/索引槽在位）；
- **`engine.remove` 盲视 DI**（delete.rs:69/108 仅查 `ns.index`）：对"索引已清
  但 DI 仍在"的 rotate 异步清理竞态残留无效，陈旧 DI 槽永不清；
- 三者串联 = §7.4 的"未归因非确定性窗口"：rotate 异步清理与 DROP 的竞态随机
  决定 live_keys 是否已空，故同二进制交替红绿。

### 8.2 修复（ddl.rs 一处，纵深防御第二层）

`drop_table__shell` 改为枚举引擎全部存活键 **live_keys ∪ 哈希索引 ∪ DI**，
sort+dedup 后逐键打 Remove 墓碑，并**兜底显式清空 ns 内存态**
（DI mark_removed 全槽 + index.clear + live_keys.clear + record_count=0），
确保复用 ns 的 CREATE 干净起步。PaxBackend 侧的 table_epochs 纪元护栏 +
DROP 后复核（B48 三刀）不受影响、继续有效。

### 8.3 验证

- `cargo test -p pks-storage --test b48_drop_recreate_race`（E: 构建目录）：
  **200 轮竞态全绿**，A=0/B=0/C=400 三检查点全过，
  `test result: ok. 1 passed; 0 failed`（两轮：带探针版 + 探针清除版各一次）。
- 环境注记：本轮构建被迫迁 E:（D: 满盘致 Bash 工具 ENOSPC，系统 TEMP 已
  重定向 E:\wb-temp）；windows-sys 编译曾挂死 2h（环境性，杀进程后
  `--offline` 重启即通）。

### 8.4 探针终态

- 本轮新增的诊断探针（engine/get.rs B48-GHOST-DI/IDX、bitcask_backend/get.rs
  B48-GHOST-CACHE、ddl.rs drop-desync/drop-remove/drop-residual/create-inherit、
  rotate.rs sync-clean-tail）**已全部撤除**；撤除后 engine/get.rs、
  bitcask_backend/get.rs、rotate.rs 与 HEAD 逐字一致，ddl.rs 仅剩修复本体。
- HEAD 中既有的 env 门控探针（rotate-scan 等）为已提交基线，保留不动。
