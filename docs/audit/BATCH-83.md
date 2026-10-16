# BATCH-83 登记册（B72：行数类定性收官 + 深度/链 gate 两补钉 + 语料勘误清单，2026-10-16）

- 编号说明：语料批次内部代号 B72；B81/82 号被同事占用（跑批器死锁根修 5819a58bd / duckdb quantile UDAF），顺延
- 改动面：`crates/pks-datafusion/src/router/df_compat.rs`（两补钉，14944b9dc + 50ab2653f）

## 一、v7 mm 族 77 条终账（全部定性完毕）

| 类 | 条数 | 定性 | 处置 |
|---|---|---|---|
| 行级值差 | 55 | 引擎真 bug（SQLite `/` 运行时类型语义） | ✅ B80 三态改写修复 |
| 行数/值数 | 12 | 8 语料错（pinned 浮点截断/丢列）+ 3 B80 补钉2 已修（expr_103/108 全过实锚）+ 1 L46185 本批修 | ✅ 定性闭环 |
| hash 类 | 10 | 语料 pinned 过期（SQLite 真值=我们≠pinned，python sqlite3 全链复算三连确证） | 勘误清单已生成（见§四） |

## 二、两补钉

1. **`14944b9dc` 深度 gate 改 AST 层数判定**：B80 首版 gate 用"操作数字符数 >400"误伤
   扁平长链——expr_91 L46185 `(46*CASE…)/70` 改写后文本 ~500 字符但 AST 浅，被 gate
   挡掉留下浮点除（208.914≠208）。DF 解析器 250 上限是**嵌套层数**不是字符数。改为
   两侧 AST 深度和 ≤45（4 倍展开 ≤180 留余量）。L46185 探针外层三态化确认。
2. **`50ab2653f` 除法链计数 gate**：连续多除链（a/b/c/d）逐个三态化时外层引用内层产物
   → 深度 **4^n 指数叠加**（expr_91 L5298 两连除即爆 250，上轮验收 err 0→10 退化实锚）。
   同投影项 Divide 计数 >3 整条跳过（保持诚实浮点/报错）；**链段共享改写挂 v9 矿**。

## 三、验收（b81-g2 台账，5 文件）

| 文件 | pass | err | mm |
|---|---|---|---|
| expr_103 | 10000/10000 | 0 | 0 |
| expr_91 | 9998 | 2 | 0 |
| expr_0 | 9996 | 4 | 0 |
| expr_16 | 9994 | 6 | 0 |
| expr_96 | 9997 | 3 | 0 |

链 gate 前后对比：err 34→15、mm 保持 0。残留 15 = depth250 系 13（语料原文超深/多除链
上游限制挂账）+ L77844 边缘 1 + 重名 1。groupby_11 = file_runner_lost 挂死族（同事
BATCH-81 死锁根修的对象面，非改写面）。

## 四、语料勘误清单（hash 类 10 条，python sqlite3 全链复算确证）

清单文件：`target/v7_corpus_fixups.json`（file/line/pinned→真值 md5）。
- `index/random/10/slt_good_9.test` L17893/17905/17917/17929/17941：`81d271044d…` → `fcfde44aee…`
- `index/random/10/slt_good_7.test` L6386/6391/6396/6401/6406：`b833e3a3ba…` → `90d00fa36b…`

pks-corpus 属独立仓，勘误以本清单为准另行提交（复算脚本：v7 mm 重建时点 DML →
rowsort 渲染 → md5，与 pinned 三方对拍）。

## 五、并行合流

同事 23:32 在 master 提交 BATCH-81 跑批器死锁根修（5819a58bd）致分叉；我的两补钉在
b81 worktree（50ab2653f），已在 worktree 侧 merge 同事提交生成 `98e739799`（编译
`cargo check` 0 error）。master 因同事共享树 WIP（mysql_type_bridge 等）暂不能 merge，
待其提交后 ff 到 98e739799。

## 六、v9 矿排序（更新）

1. 链段共享三态改写（多除链整段一次改写，消 4^n 膨胀——本批 gate 的彻底解）
2. depth250 系 13 条（DF 解析器深度上限，上游限制或语句改写降深）
3. 语料勘误 10 条 hash + 8 条行数类（pks-corpus 通道）
4. groupby 挂死族（同事 BATCH-81 根修后的复验）
