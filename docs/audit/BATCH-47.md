# BATCH-47 审计登记册（delete/10000 双 bug 实锤 + 缓存修复，2026-09-25 深夜）

- 编号说明：语料战役序列（43/44 之后）——45/46 已被同事四项攻坚/五项处置
  占用（SM9/plan49/plan46/plan50 线），本册顺延 47。
- 前情：BATCH-44 第五节挂账的 index/delete/10000 真 bug 强嫌疑——本轮探针
  三层追查定性为**两个独立 bug**，其一已修复。

## 一、bug 实锤与修复

### 47-🔴-1（已修）：写失败跳过缓存失效 → SELECT 读到失效前快照

- **复现**（`router.rs::b45_probe_dup_pk_insert_rollback`）：混合批
  `INSERT (3),(1dup),(4),(5)` 撞主键报错后 `SELECT COUNT(*)` 返回
  `DataFusionCacheHit(1)`——命中**失败前**的缓存快照，掩盖已变的存储状态。
- **根因**：`PksSqlRouter::execute` 第 3 步 `self.route(sql, stmt).await?` 用
  `?` 早退——DSQP 执行失败时 `apply_invalidation` 被跳过，但半程写入已经
  发生（存储已变、缓存已陈旧）。
- **修复**：失败路径在传错前补 `apply_invalidation`（两条路径：AST 缓存命中
  分支 + 主路径；AST 命中分支顺带补了漏掉的 `copy_scope_from_text` 兜底）。
- **验证**：探针断言转正（count 从 CacheHit 假象变实时重算）；router 模块
  36 测试绿；delete/10000 单文件复验 mismatch 残留值 5171→5150 变化证明
  读数已实时。
- **影响面**：所有"DSQP 写失败 + 后续同表 SELECT"序列——SLT 语料所有
  重复 INSERT 场景（delete/10000 的 6061 条 stmt_error 之后每个 SELECT
  都可能读到假象）。**半程写入未修，此修复只是不再撒谎**。

### 47-🔴-2（**登记修正：最小例证伪**，残差另溯源）：批原子性

- **原定性被证伪（2026-09-26 补验）**：原登记"混合批报错后 pk=3,4,5 落库
  （count 1→4）"系**算术归因错误**——4 = 1 原始行 + **后续干净批** 3 行，
  读数时机混淆。补验断言②铁证：混合批 `(3),(1dup),(4),(5)` 报错后
  **实时 pk 集 = ["1"]**（整批拒绝，SQLite 语义一致）。BulkInsert 通道在
  最小例（4 行批、冲突位次序 2/4）**已是原子的**。
- **诚实边界（未覆盖变体）**：①>8192 行直灌列存路径（`INSERT INTO...SELECT`
  10000 行形态，本语料文件存在）②冲突位于批首/批尾变体——未复验，不能由
  最小例外推。断言②已把最小例原子性钉死为常驻契约。
- **PG 口径勘误**：原登记"PG COPY 部分保留（非原子）"**有误**——PG 多行
  INSERT 与 COPY FROM 默认均为语句级原子（单语句隐式事务，报错整批回滚）；
  "部分保留"只是 staging 分批 COPY 的用户态行为。即：**整批拒绝不是
  SQLite 特例，是 SQLite 与 PG 共同的默认语义**。
### 47-🔴-3（新实锤，B48 立项）：DROP TABLE 后异步残留竞态 → 万行场景双向撕裂

- **差集铁证**（差集溯源跑批三轮截断修复后拿到引擎全量 pk 集）：
  引擎 5167 vs SQLite 基准 5133，**多留 1479 + 多删 1445 双向撕裂**，全部
  落在第二轮 INSERT 区间（L31276-61273）：
  - 多留 1479：1474 个 pk **INSERT 撞键报错却落库**（"报错行"存活）
  - 多删 1445：1436 个 pk 撞键报错且未落库（第二轮新表本该成功插入）
- **统一根因**：语料时序 = 万行 INSERT → DROP tab0（L31270）→ 重建 →
  第二轮万行逐条 INSERT（L38316 起 pk≥2347 撞键）。新表空表不可能撞键
  ——撞的是 **DROP TABLE 未清干净的旧数据残留**（幽灵行）。判重与写入
  读到不一致的中间态：判重见幽灵 → 报错；写入通道不见幽灵 → 行落库
  （两个通道竞态）。
- **最小复现**（`b47_probe_drop_table_ghost_rows`）：DROP→重建→重插同 pk
  ——count=2 幽灵在 **11 次中闪现 1 次**（不可稳定复现，全表 SELECT 与
  SUM(1) 均正常，幽灵只在 COUNT(*) 出现）；万行场景**每次必现**。触发
  条件需批量写规模/时序（攒批窗口 + 异步 fsync 竞态方向）。
- **残留数漂移同源**：5184/5171/5150/5167 四次复跑不同值——竞态窗口内
  批切分不确定性的行为特征。
- **B48 攻坚方向**：①DROP TABLE 的存储清理路径审计（PAX 列存 block +
  bitcask 热区 + 二级索引三处是否原子清）②攒批窗口内 DROP 的时序语义
  ③万行必现场景的直接复现 harness（不等最小例）。归属 pks-storage。
- 注：探针保留常驻（`b47_probe_drop_table_ghost_rows`），即便闪现也是
  竞态存在的证据；断言只锁"重插必须成功"（稳定部分），count 幽灵断言
  待 B48 修后加严。

## 二、修正记录（对 B44 第五节两处定性错误的清算）

1. "pk=10021 越界 → PAX 行寻址"**错误**——got 预览截断把 `1002|1004` 断词
   误读成 10021。教训：预览字段的词边界看清再定罪。
2. "根因在 INSERT 阶段"**部分正确**——确是 INSERT 链，但机制是 BulkInsert
   半程写入 + 缓存掩盖的叠加，非 PAX 存储层行寻址错位。
3. 单文件复现补充：b45-full 全量跑（187/622 watchdog 熔断段）与单文件跑
   残留数不同（5184 vs 5171）——非确定性来自 BulkInsert 批切分/哈希迭代
   序，复跑三次数值漂移（5184/5171/5150）为该 bug 的行为特征。

## 三、验证门

- [x] router 模块 36 测试绿（缓存修复后）
- [x] 探针 `b45_probe_dup_pk_insert_rollback` 常驻回归（断言①实时性；
  断言②半程语义待 47-🔴-2 裁决后补）
- [x] delete/10000 单文件复验：读数实时化确认（残留值漂移仍现=半程写入在）
- [ ] executor 全量回归（避免夜间独占，次日窗口补）

## 四、B47 残余挂账

1. **47-🔴-3 DROP TABLE 异步残留竞态 → B48 立项**（pks-storage：DROP 清理
   路径三处原子性 + 万行必现 harness + count 幽灵断言加严）
2. delete/10000 五条 mismatch 预期在 B48 修复后转绿
3. 溯源工具沉淀：`SLT_PREVIEW_CHARS`/`SLT_DETAIL_CHARS` 环境变量（差集
   取证用，默认不变）；引擎/基准 pk 集与差集文件在 `target/b47-*.json`
4. b45-full 剩余 435 文件深夜续跑（watchdog 熔断段）+ 批量 v3 复核
5. duckdb/pg/tidb 错误面战场（sqlite 清完后排期）

---

## B48 修复落地（2026-09-26 深夜，🔴-3 由并行会话接手完成）

### 根因（代码级闭合，非原"三处原子性"猜测）

rotate 的 `scan_raw_fmt_bitcask → register_binary_blocks` 窗口内发生 DROP+重建时，rotate 把**旧表的行注册进同名新表**= 幽灵行。逐环节核验：
- bitcask `drop_table`（F2 逐 key 墓碑）+ pax `tables.remove` + 物理文件删除均为同步执行——单看各自正确；
- 但在途 rotate 持有 DROP**前**扫出的 `raw_rows`，注册时 `self.tables.get(table)` 拿到的是**新表**——旧行直灌新表；
- 原文"幽灵只在 COUNT(*) 出现、SELECT/SUM 正常"与此自洽：count 走 hot 区补偿口径，全表 SELECT 在新 pax 表（幽灵在 count 合并视图）；
- ns_id 复用假说已证伪（`next_ns_id.fetch_add` 单调，重建拿新 id，异步 remove 对新 ns 是 no-op）——多删 1445 的另一半=判重通道见幽灵报错→该 pk 未落库，与多留同源。

### 修复：表纪元护栏（`table_epochs: DashMap<String, u64>`）

- `create_table`/`drop_table` 纪元 +1（drop 侧先于一切清理执行）；
- `rotate_hot_to_cold_inner` 首记录纪元，**注册前**（投机命中/V2V3 主路径）尾校验——不一致=表经历 DROP/重建→本轮旋转产物整体作废（数据仍在 bitcask 墓碑清理链，丢弃安全）。

### 证伪链（复现器有效性铁证，v1→v2 迭代）

- v1 教训：对账点在新世界重插之后，幽灵键与新插键同区间去重后不可见；3000 行窗口微秒级打不中——护栏禁用态仍绿=复现器无效；
- v2：检查点 A 钉在"重建完成→新写入前"（任何 count>0 即幽灵）+ stress 200 轮高频循环；
- **证伪运行（护栏临时禁用）：cycle 0 检查点 B 当场抓 68 幽灵行**——复现器有效性坐实后恢复护栏；
- 正式验证：**200/200 轮三连跑全绿**（14.5s×3）+ rotate/drop 面 15 测绿 + boundary 57 绿 + lib 编译门绿。

### 回归锚点与遗留

- 锚点：`crates/pks-storage/tests/b48_drop_recreate_race.rs`（stress 200 轮×三检查点）；
- 本修复封住"rotate 窗口内 DROP"的幽灵行路径；delete/10000 五条 mismatch 是否随之转绿待语料复跑确认（本册第 2 条挂账）；
- 攻坚方向②"攒批窗口内 DROP 的时序语义"（写路径侧）不在本修复范围，若复跑仍有残留差集再攻。

## B48 修复复验终账（2026-09-26，①挂账清零）

- **delete/10000 单文件复验：202/202 全绿，mismatch 5150→0，通过率 100.0%**（20123 statements ok）——BATCH-44 第五节挂账的 5 条真引擎 bug 强嫌疑**全部转绿**（B48 纪元护栏 + B47 router 失败路径缓存失效叠加效果）。
- 本册"遗留清单"第 1/2 条（B48 修复 + delete/10000 转绿）**闭环**；第 2 条原话"五条 mismatch 预期在 B48 修复后转绿"兑现。
- 攻坚方向②（攒批窗口内 DROP 写路径语义）：delete/10000 已零残留，无继续攻坚依据——**结案不留挂**。
- 复验命令：`SLT_CORPUS_DIR=…/sqllogictest-src/test SLT_FILES=index/delete/10000/slt_good_0.test cargo test --features sql-full --test slt_corpus_runner slt_corpus_sweep`（台账 target/slt-ledger/）。
