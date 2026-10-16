# BATCH-80 登记册（B70：动态除法三态改写——SQLite `/` 运行时类型语义，2026-10-16）

- 编号说明：语料批次内部代号 B70；对象 = v7 行级值差 55 条主力族（CASE/嵌套表达式内嵌除法）
- 改动面：`crates/pks-datafusion/src/router/df_compat.rs`（三提交）+ `scripts/check-root-cleanliness.sh`（worktree 盲区）

## 一、根因（v7 mm 族逐条 SQLite 复算驱动）

SQLite `/` 是**运行时类型语义**：双 INT → 整除（`15/77=0`）；任一 REAL → 浮点除；
**除数为 0 或 NULL → NULL（连实数除零都返回 NULL，不报错）**。DF 的 `/`：类型静态提升
（CASE 混合分支一律 float 除）+ 除零抛 Arrow error。既有 `wrap_int_div_truncate` 的静态
判定（int 闭包/CASE 全 int 分支/折叠族）覆盖不了"CASE 含 AVG 混合分支"这类运行时才知道
类型的形态（v7 行级值差 55 条里 37 含 AVG / 44 含 CASE）。

## 二、实现（`255880b0b` + `8bd19e20b` + `339ec7fe7`）

1. **动态三态改写 `rewrite_dynamic_division`**：静态判不了 int 的除法 `a/b` 等价改写
   `CASE WHEN b=0 OR b IS NULL OR a IS NULL THEN NULL WHEN a=CAST(a AS BIGINT) AND
   b=CAST(b AS BIGINT) THEN CAST(CAST(a AS BIGINT)/CAST(b AS BIGINT) AS BIGINT)
   ELSE a/b END`（整除分支双 CAST——DF 整型除也是浮点，需外层截断）。
2. **静态路线除零防护**：`wrap_int_div_truncate` 分母包 `NULLIF(right, 0)`（v7 残留
   Divide by zero 4 条根因——静态包 CAST 的产物在 b=0 时仍炸）。
3. **补钉1（`8bd19e20b`）**：walk 改**先下钻再本层**（嵌套除法先改内层：外层文本引用
   内层产物 + 内层除零防护，L77844 实锚）+ 操作数文本 >400 字符深度 gate（三态展开
   指数膨胀超 DF 解析器 250 表达式深度上限，L56068 实锤）。
4. **补钉2（`339ec7fe7`）**：`needs_df_compat_rewrite` 加 `has_divide_in_projection`
   触发——无一元+的纯除法语句（L61211 `NULLIF(75,..)/- -86` 实锚）原本不进 df_compat，
   两个除法改写面都没机会跑。

## 三、验收（expr_16/expr_0/expr_109 + 前轮 6 文件）

- **mm 全清**：L61211 整除 0 ✓（三轮 exe 竞态排查后定案：单测/test-build 探针均绿而
  release exe 旧版假阴——release exe 重建后 mm=0）
- expr_109 10000/10000 全过；expr_16 9998+2、expr_0 9998+2
- **挂账残留（4 条 err）**：3 条 depth250 = 语料 SQL **原文**即超 DF 解析器表达式深度
  上限（NULLIF/CASE 数百字符深嵌套，与改写无关，上游限制）；1 条 L77844 内层除零
  （NULLIF 参数内 CASE-COUNT 混合形态，分析成本>收益，边缘挂账）

## 四、事故与教训（B80 过程全记）

1. **共享树 4 次被 reset 清 WIP**（B72 覆盖登记册 / B79 清修复 / B80 清修复+清同事自己
   入库文件）——对策升级：**worktree 内直接 commit**（独立 index 不受共享树 reset
   影响），共享树 ff-only 拉取。附带找回同事被清的 4 个入库欠账文件
   （check_estimated_rows_table_fn / pg_catalog_ext / plan63 主文件 / rls_policy——
   两堵 pre-commit 门两处悬空，堵所有人提交）。
2. **门禁 worktree 盲区**：check-root-cleanliness 把 worktree 的 `.git` gitdir 链接文件
   判非法（两个循环都要跳过）——已修入库。
3. **exe 竞态三课**：23:11 构建 exe 污染（B79 的 75 条假残留）→ 本批 release exe 旧版
   假阴（探针绿跑批红）——**探针用 test build、验收用 release exe，两者构建时点必须
   都晚于最后一个 commit**；跑批 exe 构建前记录 worktree git status 快照。

## 五、mm 族（v7 77 条去重）终账

| 类 | 条数 | 定性 | 处置 |
|---|---|---|---|
| 行级值差（int div 语义） | 55 | 引擎真 bug | ✅ 本批修复（三态+静态+触发面） |
| hash 类 | 10 | 语料 pinned 过期（SQLite 真值=我们≠pinned，python sqlite3 全链复算确证） | 待 pks-corpus 勘误 |
| 行数/值数类 | 12 | 待逐条对拍（部分同语料过期类） | 待勘误通道 |

除零 NULL 语义修复同时清掉 v7 新语料的 Divide by zero 残留族（4 条 + 未量化的
gate 前误报面）。
