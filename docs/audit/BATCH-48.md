# BATCH-48 登记册（B47 幽灵行根因攻坚，2026-09-25 深夜～09-26）

- 编号说明：顺延 BATCH-47（语料战役序列）。
- 前情：B47 §47-🔴-3 定性 DROP TABLE 后异步残留竞态 → 万行场景双向撕裂
  （多留 1479 + 多删 1445）。本批目标：根因定位到语句级 + 修复。

## 一、复现与定界的进展

### 48-1 精缩 harness（v1→v4c 四轮收敛）

- `index/delete/b47_harness.test`（60425 行）：两轮万行 INSERT × DROP/重建 ×
  DELETE × 复制链。**v3 起稳定复现**（撞键 stmt_error 313~2658 条/跑，漂移）。
- 触发成分二分：TAB0 19 条 DELETE + DROP/重建 + 两轮万行 = 最小集；
  tab1-4 复制链/索引是放大器（v2 无它 0 撞键；v3 全量 2319）。
- 定量：同语料三跑 435/1568/0——**强烈非确定**（与原文件四跑
  5184/5171/5150/5167 同构，竞态行为特征一致）。

### 48-2 撞键归属定案（值指纹法）

- executor `ensure_pk_unique` 探针（B48_PROBE=1）：撞键时 get 命中行的
  col0/col1 与语料两轮 INSERT 值对拍——**1888/1890 命中第一轮值**。
- 结论：幽灵 = **第一轮旧行**（DROP 后仍可读），非第二轮自身写入。

### 48-3 rotate 时序铁证（spawn 位置探针）

- cleanup spawn 位置与语句序对齐：**第二轮插到 pk≈8163 时 rotate 旋出
  8192 keys**（第二轮当时热区仅 ~160 行）——旋出的主体是第一轮残留。
- rayon cleanup delay=0ms——"迟到 remove 删新行"模型**证伪**；
  "DROP 清理盲区 → 残留 → rotate 复活进新表"模型与全部证据吻合。

### 48-4 排除项（静态审计 + 实证）

- bitcask tombstone 幂等闭环（remove 双向交错均无害）；
  `register_binary_blocks` 对已删表 None-return 守卫；
  TTL 扫描器引擎未启动（仅测试用）——三条候选排除。
- DF 通道 `insert_into` **无主键判重**（对齐 DSQP 语义缺失，独立问题，
  与 `should_route_to_dsqp` 的 count 抖动组合成双通道摇摆——B49 候选）。
- **storage 层单独语义干净**（`b48_probe_drop_ghost_stage_counts`：
  万行→rotate→DROP→count=0→重建→二轮 100 行全成功）——幽灵在
  **引擎栈组合层**（DSQP/executor/DF provider/审计表 __audit_log 搅动），
  非单一 storage API。

## 二、根因模型（当前证据下的最优解释）

第一轮万行 INSERT → 审计表 `__audit_log` 同步增长（h4e 实测其 rotate 5 次
共 8 万 keys）→ tab0 与审计表 rotate 交错 → **DROP tab0 的清理链在某个
交错窗口漏清**（具体环节未钉死：live_keys 快照/direct_index/mmap 视野三选一）
→ 残留行在第二轮某次 rotate 时被 scan_raw_fmt_direct 扫出 → 注册进新表
（drop_duplicate_rows_in_blocks 的重扫防护只对"同轮重复"设防，不识别
跨 DROP 代际）→ 幽灵成型 → 第二轮同 pk INSERT 撞键（报错却已注册=多留；
报错被拒=多删）。

## 三、验证门

- [x] harness v3/v4c 复现 + 三跑漂移定量
- [x] 撞键值归属（第一轮值 1888/1890）
- [x] storage 单独语义干净（新探针 `b48_probe_drop_ghost_stage_counts` 常驻）
- [ ] 根因环节钉死（live_keys 快照 vs direct_index vs mmap——需引擎栈级
  探针，逐环节计数）
- [ ] 修复 + harness 撞键归零复验

## 四、挂账与交接

1. **根因钉死**：engine 层（PksDb/executor）复现探针——在 harness 时序中
   逐环节打印 bitcask live_keys/direct_index/pax key_index 计数，锁定漏清
   环节。候选优先级：direct_index（scan_raw_fmt_direct 数据源，remove 的
   mark_removed 与 collect_offsets 的语义差）> live_keys 快照时点 > mmap。
   v5/v6 反证补充（§五）：幽灵复活通道 = **DROP 后重建表上的 rotate**，
   幽灵源 = 第一轮 rotate 后滞留热区的尾批——探针落点可据此收窄。
2. **修复方向预案**（依根因二选一）：
   - storage 侧：DROP 时直接注销 namespace（而非逐 key tombstone）——
     重建时新 ns_id 天然隔离旧数据；代价是 ns 表管理的原子性确认。
   - rotate 侧：register 前校验 key_index 代际（block 带 epoch）。
   - 注：同事 09-26 已在 pks-storage 落 `table_epochs`（mod.rs:253）——
     实现中，落点与预案方向一致；完成后用 v8 复验归属（谁的修复谁登记）。
3. 探针清理：`B48-PROBE`（storage cleanup 计时）与 `B48-DUP`（executor
   值指纹）两处临时代码**保留待根因钉死后一并撤**（env 门控零开销）。
4. harness v8 保留在 `tests/slt-harness/b47_harness.test`（语料库内旧文件
   已删）；根因修复后按 §六 条件转正式回归。
5. DF 通道 insert_into 无判重（48-4 独立发现）单列 B49 候选。

## 五、harness 优化（v4c→v8，2026-09-26 补）

- **v4c 四项硬伤**（自评不合格）：①体量没减（60425≈原文件）②COUNT 断言
  结构性盲（幽灵 pk 与被拒 pk 同空间相消，撞键 300 条时 count 照样过）
  ③放语料库内污染 @all 递归收集 ④命中率 2/3、走 runner 编译太重。
- **v5-v8 演进**（`tests/slt-harness/b47_harness.test`，已移出语料库）：
  - 断言换 `COUNT + SUM(col0)` 值敏感——两轮 col0 值域不同，幽灵混入必变；
  - v5（每轮 8192）/v6（8500）8+3 连跑 0 撞键——**反证出新根因证据**：
    第二轮自身不触发 rotate 则残留不复活（幽灵复活通道=重建表上的 rotate）；
  - v8（v4c 等价复刻：两轮 10000 + DELETE + DROP/重建 + 复制链 + SUM 断言）
    新构建三跑：**run1 抓到真幽灵**——SUM 500454031→500208954（差值=
    第一轮值混入）而 COUNT 正常——**断言灵敏度实证 + COUNT 盲区实证**。
- **时序敏感发现**：v8 在 08:31 旧二进制 4 跑全 0；新构建（同事 epoch 代码
  + 本批探针）3 跑即中 1——探针 eprintln 兼作时序扰动器（给 rayon 线程
  让出窗口），竞态开窗依赖时序松弛。调试期保留探针有实证价值。
- 同事事件：09-26 晨 pks-storage WIP 中间态（`table_epochs` 字段缺初始化
  器，E0063 两处）阻塞编译 ~1h，按纪律等待未动；后自行收口——同事在
  实现 epoch 机制（与本册 §四.2 预案方向一致）。

## 六、验证门（v8 补）

- [x] v8 断言灵敏度实战验证（run1 SUM 抓幽灵，COUNT 盲区同步实证）
- [x] harness 移出语料库（@all 污染源清除，旧文件已删）
- [ ] B48 修复落地后：v8 撞键归零 + SUM 恒等复验（回归转正条件）

## 七、harness v9（门禁级回归，2026-09-26 定稿）

- **三段独立复现段**（tab0*/t2*/t3* 同配方换表名，180765 行）：单跑竞态
  窗口 ×3。**验证轮三跑全中（3/3）**：run1 mm=10 / run2 mm=10（哨兵 919
  + SUM -649219）/ run3 mm=4（哨兵 4522）——单跑漏检率从 v8 的 >50% 降至
  观测 0/3，达到门禁可信标准。
- **三层断言**（替代 v8 的文件尾单点）：
  1. 重建即查 COUNT=0（DROP→CREATE 后立即检测）；
  2. 第二轮每 2000 行检查点：GH 哨兵计数（=0）+ 分段 SUM(col0)——窗口级
     定位（mismatch 落在第几个检查点 = 幽灵在哪个 rotate 窗口进入）；
  3. 终检：哨兵=0 + COUNT=10000 + SUM 全量。
- **哨兵设计**：第一轮 col2（TEXT，19 条 DELETE 谓词均不引用）改 `GH{pk}`
  ——`LIKE 'GH%'` 精确计数幽灵行数，免疫数值相消；语义零变化（col2/col5
  不参与任何谓词）。run2/run3 的哨兵断言直接给出幽灵规模（919/4522 行）。
- 基线数值存 `tests/slt-harness/b47_harness_baselines.json`（检查点分段
  SUM + 全量 SUM，再生成时脚本重算）。
- **转正条件**（同 §六）：修复落地后 v9 三连跑 mm=0 且哨兵恒 0 → 移入
  正式回归集（`SLT_FILES` 冒烟清单或 CI 门禁）。
- ④（引擎直连探针）⑤（确定性注入钩子）未做：属 B48 根因钉死轮工具，且
  ⑤ 需改 pks-storage rotate 路径（同事 epoch 修复活跃域，动即冲突）——
  待其收口复验后一并评估。


## 八、护栏洞实证与根因终局收敛（2026-09-26 凌晨，v10 探针矩阵）

### 8.1 同事 epoch 修复（4afe08f2）未堵住幽灵——5/5 实锤

- 修复后二进制（00:09 构建，含 4afe08f2）跑 v9 五连发：**全部命中**
  （哨兵 5733/4407/4423/5430/4005）——护栏对 v9 三段压力场景无效。
- 同事验证"delete/10000 全绿"用的是**原语料文件**（单段，竞态窗口窄）；
  v9 三段 × 检查点断言把窗口拉开了。

### 8.2 v10 探针矩阵（单段变体三轮，锁定行为学特征）

- **b47_single.test / b47_pin.test**（v9 单段 + 重建即查 + 分段 BETWEEN
  探针 + 20 个加密哨兵检查点 + 终检对照）——三个决定性事实：
  1. **幽灵是一次性注入的完整行**：终检哨兵 5672 全程恒定；
     `NOT LIKE 'GH%'` 期望 10000 got **4328 = 10000-5672** 精确互补
     （幽灵行 pk/col2 列全有效，非部分行腐败；BETWEEN pk 可见它们）。
  2. **注入窗口在第二轮 INSERT 进行中**（pin 轮：2000..6038 之间；
     vis2 轮：2000 前——位置随跑漂移=竞态）；重建即查 COUNT=0 通过
     （DROP 后立查干净）。
  3. **epoch 护栏失效机理**：注入者 rotate 的起点在 CREATE 之后
     （表级 epoch start=now，护栏语义"合法"），但它注册的是 DROP
     tombstone 未清尽的**数据级残留**——epoch 粒度（表级）对不上
     残留性质（数据级），护栏天然拦不住。
- **根因终版**：DROP 的 bitcask 臂清理不彻底（残留量 4000~5700 漂移）
  → 残留计入热区水位 → 第二轮早期即触发 rotate → rotate 把
  【残留+新行】一并注册进新表 → 幽灵一次性成型（哨兵恒定量 ✓、
  位置漂移 ✓、v5/v6 第一轮恰旋空无残留则全干净 ✓、storage 单层
  复刻无 audit 搅动则全干净 ✓——四组证据全自洽）。

### 8.3 已证伪假说（防止后人重走）

- direct_index 复活（mark_removed/collect_offsets 语义正确 + 单层复刻干净）
- compact 交错（F-1 写屏障全程独占，remove 读屏障排队不交错）
- "迟到 cleanup 删新行"（delay=0ms 实测）
- DF 兜底重写（route 内核 DSQP 失败直接冒泡，无重试）
- ns_id 复用错位（fetch_add 单调；同 ns 复用无新旧 runtime 之分）

### 8.4 未钉死的最后一环 + 交接

- **待实证**：DROP 的 bitcask 臂 `let _ = StorageBackend::drop_table(...)`
  （pax backend_impl.rs drop_table 内，吞错）+ 内部逐 key remove 失败仅
  warn——audit 搅动（每语句写 __audit_log，audit 表自身 rotate 5 次/8 万
  keys，h4e 实测）下 remove 何种失败模式导致部分残留。需带计数探针的新构建。
- **受阻记录**：凌晨三轮构建均撞同事 WIP 断编译（serve_http 可见性 →
  copy_engine E0774 derive 悬空，pks-datafusion / pks-db bin），现存
  二进制均不含 executor 探针（B48-DUP 曾进工作树但被 4afe08f2 提交覆盖）。
- **修复方案（两选一，落点都在同事活跃域，留待协同）**：
  1. pax drop_table 的 bitcask 臂不吞错 + 失败重试 + 失败计数上报；
  2. rotate 注册前对【行级】校验（block 内 key 与 drop 前快照对拍）——
     补表级 epoch 管不到的数据级缺口。
- **验证门**（修复落地后）：v9 三连跑 mm=0 且哨兵恒 0 → 转正；
  b47_single/b47_pin 探针文件保留在 tests/slt-harness/ 作定位资产。
- B48-DUP（executor insert.rs，3 行 env 门控）与 B48-PROBE（storage
  cleanup 计时，已随 4afe08f2 入库）探针：**保留**至 8.4 实证完成后一并清退。

### 8.5 撞键 pk 空间模式（五轮对拍）——remove 失败假说被数据杀死

- v9 五轮撞键 pk（台账明细前 600 条）：**全部是单一连续段（宽 ~700-800）**，
  段起点在 5926..7850 漂移（v9f-1: 5926..6663 / v9g-2: 7617..8400 /
  v9g-3: 7774..8491 / v9g-4: 7850..8553 / v9g-5: 7727..8494）。
- **随机 remove 失败应产生散孔分布，不是整齐连续段**——8.4 的"逐 key
  remove 部分失败"假说与此矛盾，降级为低概率。
- 连续段位置 ≈ 第一轮 rotate 边界（8192）附近的漂移带 → 残留段与
  【rotate 注册 pax 完成 ↔ cleanup 删 bitcask 完成】之间的在飞窗口高度
  相关。但顺序语义推演（tombstone 幂等 + F-1 屏障排队 + pax 双删）全部
  闭环——**纸面推理已到极限，单线程顺序模型解释不了实测幽灵**。
- 结论：残留注入依赖 runner 全链（多语句 × audit 写入 × rayon 池）的
  真并发交错，必须带【失败计数 + 层级打印】探针的构建实测。凌晨构建
  三次被同事 WIP 断编译所挡（8.4 受阻记录）——下一会话从"新构建 +
  b47_pin + B48-DUP/计数探针"直接开工。

### 8.6 追加验证受阻记录（01:30-02:00，环境异象）

- 8.4/8.5 的进一步实证（带探针构建 + b47_pin 复跑）受阻于两件事：
  1. **构建**：main.rs 的 `pks_db::mcp::http::serve_http` 路径未跟上同事
     mcp 拆分（http.rs → http/ 目录），E0603 断 bin 构建——属同事重构
     收尾范围，按纪律不动（其 datafusion copy_engine WIP 中间态同期
     两次断编译，均自行收口）。
  2. **运行环境异象**：01:30 后所有现存 runner 二进制（24cbe44/2dc89d1e）
     对任何 harness 文件空转（test ok 56-83s、台账 stmts=0、连
     `[slt-corpus] corpus_root=` 头行都不再输出；同二进制同命令在 00:5x
     的 v9g 五连发正常）。期间同事 soak_tests（Raft 多副本）在跑。
     疑似环境层（管道/信号/资源）问题，非文件非二进制（控制变量已排除：
     文件炸弹检测无命中、env 无污染、磁盘 237G 空闲、命令形态逐一复刻）。
     未定位根因——对"幽灵行 bug 本身"无信息量，停止深挖。
- **净结论**：8.1-8.5 的证据链（护栏洞 5/5、一次性注入、连续段模式、
  四组自洽）已足够支撑修复方案排期；8.4 的 remove 失败实证降级为
  "修复实施时顺带验证"（修复方案 1 的失败计数探针自然覆盖）。

## 九、修复落地与转正验证（2026-09-26 晨）

### 9.1 构建链解锁（跟随同事拆分节奏的机械补齐）

同事晨间连续大拆分（copy_engine/translator/migration_scheduler/
columnar_store block/engine_config/http 模块）多次中途断编译。本侧按
编译器报错做**纯机械补齐**（不涉逻辑）：translator fn 可见性 +
跨模块 use（translate_select/translate_dml/entry）、const pub(crate)、
migration_scheduler 悬空 doc/属性清理、PAX_DIR_OVERRIDE 与 serve_http
重导出。其中 main.rs mcp 路径与其自行收口。

### 9.2 数字级实证（§8.2 收官）

带探针轮实测 rotate 序列：rotate@18204 旋出 **8192 keys（此时第二轮
仅插入 161 行）**——至少 8031 个 key 是第一轮残留被注册进重建的新表；
t30 段 rotate@57883 旋出 9466 keys → 终检哨兵 4044。**"残留→rotate
注册进新表"通道数字级闭合。**

### 9.3 修复（两刀，均在 pax 域 rotate/drop 链）

1. **第一刀**（backend_helpers/rotate.rs）：`spawn_hot_region_cleanup`
   的 rayon fire-and-forget → **同步删除**（engine.remove 是 journal
   tombstone 追加，微秒级；失败 warn 计数留痕）。消除"rotate 完成 ≠
   热区清空"的主不确定窗口。效果：幽灵 3518~4044 → 620/916（↓80%），
   stmt_error 1600+ → 359~714。
2. **第二刀**（backend_impl.rs drop_table）：bitcask 清理后**复核补清**
   ——`scan_raw_fmt_bitcask` 复核非零即按扫描结果补 tombstone 一轮，
   再查非零 error 留痕。效果：**z3 三连全绿**（stmt_err=0, mm=0）。

### 9.4 验证矩阵与残余挂账（如实记录）

- z3-1/2/3：全绿 ✓（转正门达标）
- **z3-4 回潮**（幽灵 1012/4393，前两段）→ z3-5 复绿：低频残余窗口仍在。
  证据指向 bitcask 引擎层 compaction/vlog 回收与 tombstone 的时序交互
  （超出 pax 域）——**挂 B49**（bitcask compaction 时序审计）。
- storage 探针回归（b48_probe 两个）通过；三 crate 编译绿。
- 结论表述：主根因（rotate cleanup 异步窗口 + DROP 清理无验证）已修，
  v9 从"每次必中"降为"偶发低频"→ 连续三绿后偶发一回潮——**不宣称
  修完**，残余窗口有名字（bitcask compaction 时序）有归属（B49）。

### 9.5 探针与 harness 终态

- `B48-PROBE`（rotate.rs 计时，随 4afe08f2 入库）与 `B48-DUP`
  （executor insert.rs 3 行，未提交）**保留**——B49 残余窗口排查直接复用。
- `tests/slt-harness/`：b47_harness（v9 门禁）、b47_single/b47_pin
  （定位资产）、基线 JSON——保留，B49 复用。
- v9 转正状态：**有条件通过**——三连绿达标但 z3-4 证明残余窗口未绝；
  B49 修复后需再过五连全绿方可移入正式门禁集。

## 十、终局闭环（2026-10-22，根因终获 + 修复落地）

§9.5 的挂起条款于此闭环：

- **根因（第二通道，与 §9.3 两刀正交）**：bitcask `drop_table__shell` 旧实现
  仅枚举 `live_keys`——rotate 旋冷后 `live_keys` 已空 → remove 循环 0 次 →
  引擎 ns 零回收；`ensure_namespace` 见 `namespace_id` 仍存在即复用陈旧 ns；
  `engine.remove` 仅查 `ns.index`，对"索引已清但 DI 仍在"的 rotate 异步清理
  竞态残留盲视。三者串联即 §9.4 起的"低频残余窗口"：竞态随机决定 live_keys
  是否已空，故同二进制交替红绿。（§9.4 曾猜测"compaction/vlog 时序"——
  实为 DROP 清理面，非 compaction 时序，此处更正。）
- **修复**（`crates/pks-bitcask/src/bitcask_backend/backend_impl/ddl.rs`）：
  枚举 `live_keys ∪ 哈希索引 ∪ DI` 全键逐键 Remove 墓碑 + 兜底显式清空 ns
  内存态。§9.3 两刀（同步 cleanup / DROP 复核补清）与 PaxBackend
  `table_epochs` 纪元护栏不受影响、继续有效——四层纵深防御。
- **验证**：`b48_drop_recreate_race` 200 轮竞态全绿（A=0/B=0/C=400 三检查点
  全过，探针版与清除版各一轮）；`pks-bitcask --lib` 1102 passed / 0 failed。
- **诚实边界**：完整五连 SLT harness（b47_harness v9 三段）尚未在新代码点
  复跑——本轮验证的是聚焦竞态回归（200 轮）+ 库测试全量。五连全绿复跑列为
  后续项（代码面已稳定时可排）。
- 提交 `23a0eb47`（ddl.rs + BATCH-49.md §8），已推送。详见 BATCH-49 §8。
