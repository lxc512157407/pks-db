# BATCH-124：jsonb 下标列键 + `FROM repeat()` 行生成——级联链收口

日期：2026-10-23
语料：`corpus/pg-regress-slt/jsonb.slt`（890 分母，已提交语料）
基线：`target/slt-ledger-s25-run`（798/890，同事 S25 run 口径）；本批跑批
`target/slt-ledger-b123`（802/890，**含同事 S25 二件（`c86547c78`，04:22）
在 11:34 编译里的自然收益**——见 §三归属对账）。

## 一、修的两件（`test_jsonb_subscript` 下标级联链）

### 1. 双裸标识符下标 `test_json[id]`（2 条 query）

- 修前指纹：`array_element does not support type Utf8` ×2（jsonb.slt:4310/:4316）。
- 根因：`is_text_key_index` 只认字符串字面量；`id` 是 text 列引用，
  root `test_json` 是裸列 → 不改写 → DF 落 array_element(Utf8) 报错。
- 修（`router/df_jsonop.rs`）：`is_ident_key_index`——root 与下标**都是
  裸标识符**时判 jsonb 键语义（PKS 无 map 类型、PG 数组下标要求整数，
  `col1[col2]` 只可能是 jsonb 键；全语料仅 `test_json[id]` 一种形态，
  误伤面为零）。needs 门同步放行。SET 位（:4313）由 S8b 文本层
  `pks_jsonb_subscript_set_path` 原生承接（键实参收文本，标识符运行时即
  文本），本轮补单测钉住。

### 2. `FROM repeat(<v>, <n>) <alias>` 行生成（1 条 stmt，前移）

- 修前指纹：`table function 'repeat' not found`（jsonb.slt:4306）。
- 根因：PG 的 SRF 行生成形态（500 行、别名即列名）；DF 只认标量 repeat。
- 修：新增 `parser/rewrite_from_repeat.rs` →
  `FROM (SELECT repeat(<v>, 1) AS value FROM generate_series(1, <n>)) <alias>`
  （别名标量折叠与 S14 df_aliasrow tf_aliases 同宿）。窄化：仅 FROM 位置
  + 后随别名 + 实参无嵌套括号；标量位 repeat 零扰动。
- **效果=前移一层**：改写生效后错误从 "table function not found" 变
  "table 'test_jsonb_subscript' not found"——INSERT..FROM(派生表) 的
  路由/DSQP 面缺口（temp 表作用域 + INSERT 子查询源），归属另批。

## 二、实测

- 单测 +8 全绿：df_jsonop 2（ident_key / mixed_ident 保守边界）、
  rewrite_from_repeat 5、rewrite_jsonb_subscript 1（ident_key_assign）。
  两模块全套回归零新增失败（607 过/6 败既有 + df_jsonop 34/34）。
- 台账（b123 vs s25-run，同 890 分母）：**新转 pass 6 条**，其中本批
  `4310`/`4316` 2 条；stmt ok +2（SET 位与 SELECT 位下标各计）。
  query 失败行清单双侧各 97 行。

## 三、归属对账（重要——不能把同事的收益记我头上）

| 行 | 归属 |
|---|---|
| 4310 / 4316 | **本批**（下标列键改写） |
| 2666 / 2671（`j >` 比较族）/ 3544 / 3549（`- text[]` 删键） | 同事 S25 二件（`c86547c78` 04:22 提交，晚于 s25-run 04:04 台账，b123 11:34 编译自然含入） |
| 4372–4417 的 jsonb_to_tsvector ×8（b123 相对 docsync"新增失败"） | **非回归**：HEAD 代码树 tsvector 注册为零（仅注释），`Invalid function` 是恒真行为；s25-run（04:04）里它们 pass 系同事当时工作树含实验代码的口径差。属 FTS 架构挂账（BATCH-118 §A） |

## 四、方法论

1. **跨行级联链要分段归因**：`repeat 断供 → INSERT 失败 → 下游断言空跑`
   的链上，修最上游只让错误下移一层（"table function" → "table not
   found"）——错误指纹变了但行没绿，这不是失败，是诚实前移；链上每段
   可能属不同的面（本批 parse 层、前移段是 INSERT 路由面）。
2. **台账对拍必须固定基线时点**：共享检出上多窗口并发，跑批二进制含谁
   的提交取决于编译时刻——b123 一拍里混着我的 2 条与同事的 4 条收益。
   归属以 `git log` 时序 + 指纹域（FTS 注册零存在）逐条判定，不按批次
   差额整包认领。
