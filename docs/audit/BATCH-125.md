# BATCH-125：jsonb_strip_nulls 渲染口径双型分叉——+4（806/890，90.6%）

日期：2026-10-23
语料：890 分母（已提交语料）；基线 `target/slt-ledger-b124c`（802）→
本批 `target/slt-ledger-b125`（**806**）。

## 一、根因

`json_strip_nulls` / `jsonb_strip_nulls` 共用 `strip_nulls_impl`，出口
`serde_json::to_string` 紧凑形态。json 型期望恰是紧凑（json.slt:1897
`[1,2,null,3,4]`）——**jsonb 型期望是归一空格**（jsonb.slt:3229/:3234/
:3239/:3244 期望 `[1, 2, null, 3, 4]`/`{"a": 1, "c": [2, null, 3], ...}`），
got 全部差空格。与 S20「json 原文保真 / jsonb 归一」的双型口径同构，
strip_nulls 是漏网的最后一个共用出口。

## 二、修（`crates/pks-sql-compat/src/jsonb_functions.rs`）

- `strip_nulls_impl` 拆为 `strip_nulls_impl_render(args, pg_normalized)`：
  json 型绑定原 impl（紧凑，零行为变化）、`jsonb_strip_nulls_impl` 新增
  （`render_value_pg` 归一空格出口）；`jsonb_strip_nulls_udf` 改绑后者。
- 删除语义零改动（对象 null 键递归删、数组 null 保留——jsonb.slt:3397 锚）。

## 三、实测

- 单测 +2（batch_125_tests：jsonb 归一 4 断言 + json 紧凑防误伤 3 断言）；
  全套 612 过 / 6 败（同批既有：S23 存量 2 + temporal 1 + DDL 1 + MySQL 2）。
- 台账对拍 b124c → b125：**新转 pass 4**（3229/3234/3239/3244），
  新增失败 4（4423/4432/4441/4446）——**全数 jsonb_to_tsvector**（FTS 架构
  挂账族）的"空表假 pass 诚实显形"（与 4306 收口后 4420 同机理，BATCH-118
  方法论第 1 条复刻），非本批因果（本批改动仅 strip_nulls 出口）。

## 四、方法论

**共用 impl 的双型函数，改出口前先查两型语料期望**——本批第一版直接换
归一渲染，json 型 4 条会从 pass 打红（json.slt:1897 紧凑期望）；台账单侧
绿不代表另一侧没被打红，双型分叉必须双侧断言。
