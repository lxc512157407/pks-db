# BATCH-122：build_object 族数组值承接——BATCH-120 前移缺口收口

日期：2026-10-23
语料：`corpus/pg-regress-slt/json.slt` + `jsonb.slt`（**918 query**——同日本轮
`1d7bda6e7` 用修复版转换器重生成了 json 家族语料，分母 890→918，与旧口径
不可直比；本批对拍全部用同语料同 runner 双批次）

> **勘误（2026-10-23 收口后）**：`1d7bda6e7` 的语料重生成已被同事
> `65eaf16ae` 前向撤回（重生用漂移后的本地 `expected/*.out`，净引入 383 个
> mismatch，属回归），分母回到 **890**。本批的结论不受影响——双批次对拍
> 的有效性只依赖"同语料同 runner"，与分母数值无关；文中 918 行号已随撤回
> 失效，对应回退后行号为 json.slt:1579 / jsonb.slt:1092。回退后全量复测
> （`target/slt-ledger-docsync`）：**796/890（89.4%）**，stmt 493/20，
> 本批两条 build_object 目标仍 pass。

## 一、根因（BATCH-120 的"前移"兑现）

BATCH-120 剥 `::regclass` cast 后，`json.slt:1710` / `jsonb.slt:1187`（旧行号
1579/1092）前移到下一层缺口：

```
Execution error: json_build_object value must be text/number/boolean (got List([9, 8, 7]))
```

PG 语义 `json[b]_build_object('e', array[9,8,7]::int[])` → `"e": [9, 8, 7]`
（数组是合法值）。本仓 UDF 值分支只收标量，`ScalarValue::List` 落 other 报错。

## 二、修（`crates/pks-sql-compat/src/jsonpath_functions.rs`，+94）

两个 impl（`jsonb_build_object_impl` / `json_build_object_impl`）的值分支补：

- `ScalarValue::List(arr)` → `list_scalar_to_json_text(arr)`：紧凑 JSON 数组
  文本 `[9,8,7]`；**递归**支持嵌套 List；元素遍历按 `value_offsets()[0]` 行
  切片（List 的 values 是多行共用扁平池，按 `0..arr.len()` 遍历会错取——
  首版只出 `[9]` 即此坑，单测炸出）；NULL 元素 → null。
- 元素标量口径同 `scalar_lit_to_json`：数值/布尔原生、文本按 JSON 探测
  （合法字面量透传、普通串加引号）。
- 下游 `json[b]_build_object_text` 的 `from_str` 探测收紧凑文本后按各自口径
  重渲染（jsonb 空格 / json 插入序），**渲染层零改动**。

## 三、实测（同语料同 runner 双批次对拍）

| 批次 | 内容 | stmt ok/err | query pass | 指纹 |
|---|---|---|---|---|
| b121c | 纯 HEAD（对照） | 489 / 29 | 606/918 | value must ×2 |
| b121d | HEAD + 本批 | **491 / 27** | 606/918 | value must ×**0** |

- **两条目标转 pass**（stmt 面；query 面不动是语句形态使然）。
- **零回归**：query 失败行清单两批次逐行一致（diff 空）。
- 单测 `build_object_array_value_jsonb_and_json`：双口径断言锁死
  （jsonb `{"x": [9, 8, 7]}` / json `{"x" : [9,8,7]}`）。
- 台账：`target/slt-ledger-b121c` / `target/slt-ledger-b121d`。

## 四、方法论

1. **List 值遍历必须按行切片**：`ListArray.values()` 是全部逻辑行共用的
   扁平元素池，`0..arr.len()` 遍历的是**行数**不是元素数——首版只渲染出
   首元素，靠单测期望 `[9, 8, 7]` vs 实际 `[9]` 当场炸出。
2. **对拍基线要同语料快照**：本批期间语料被重生成（890→918），直接对拍
   旧台账会得出虚假增量；同语料双批次（stash 对照）是唯一干净口径。
3. **BATCH 编号并发撞号第二次**（120 之后 121 又被同事同日占用）——并行
   窗口下建档前先 `ls docs/audit/ | sort -t- -k2n | tail` 取尾号。
