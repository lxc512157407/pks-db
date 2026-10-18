# BATCH-89：隐式聚合同列 schema dup（v8 矿位③，14 条全清）

> 2026-10-18。并入 master（86e1a9376）。矿位：BATCH-84 清单③ duplicate field 18
>（台账条目 14 + 邻近 4 同族）。

## 探针四连定罪（B89 e2e 探针，b89_dup_probe）

| 探针 | SQL 形态 | 结果 |
|---|---|---|
| p1 | `SUM(-col1) + SUM(+col1)`（双裸列） | OK |
| p7 | `SUM(CAST(col1)) + SUM(CAST(col1))`（同型双 CAST） | OK |
| p3 | `SUM(-col1)*18 + SUM(CAST(-col1))`（**直接引用+CAST 混排**） | **ERR dup** |
| p5 | p3 第二处包 `(col + 0)` | OK |

结论：**无 GROUP BY 隐式聚合投影中，同一裸列（或 CAST(NULL)/Number 字面量）
出现在 ≥2 个不同聚合体的"直接/近直接引用"位**（Identifier / Unary / Nested /
Cast 一层内）→ DF 对直接列引用注册 unqualified 裸名，CAST 表达式注册 cast 名，
两条路径对同一列各注册一次 → "Schema contains duplicate unqualified field name"。
SQLite 单组多聚合同列合法。首轮修复后残余 3 条全是 **CAST(NULL) 多实例**族
（COUNT/AVG(MIN) DISTINCT CAST(NULL AS INTEGER)——"null" 字段名注册两次），
口径扩 Value 后全清。

## 修复：rewrite_dup_agg_column（新改写器，挂 rewrite_df_compat 链尾）

- 第一遍只读收集：投影中聚合体内 near-direct 链终点的列名/`null`/`num:N` 计数；
- 计数 ≥2 的键进 dup 集；
- 第二遍改写：第 2+ 次出现的聚合参数**整体**包 `(param + 0)`——int/real 恒等、
  NULL+0=NULL 传播一致、字段名变为表达式名消除撞名（p5 验证）。

## 验收

- 65 测试绿（含 4 个新单测 + e2e：改写后隐式聚合双 SUM 同列可执行）；
- 两轮抽验：duplicate field **14 条全清**（slt_good_112 err 3→0）；
- slt_good_114 出现 1 条新 mm——**定性为揭盖非回归**：该语句原是 dup err
  （从未算出值），B89 修复后第一次能执行，暴露底下的浮点除值差
  （NULLIF 分母不在动态三态安全渲染名单——深层已知残留，见矿位⑤）。

## v8 矿位进度（B84 清单全览）

| 矿位 | v8 残留 | 状态 |
|---|---|---|
| ① 整数除零（WHERE） | 28 | ✅ BATCH-88 第一刀 |
| ② GROUP BY 自由列 | 26 | ✅ BATCH-88 第二刀 |
| ③ duplicate field | 18 | ✅ 本批（全清） |
| ④ depth250 上游 | ~110 | 挂账上游（v9 实验证明文本改写无解） |
| ⑤ NULLIF/CASE 分母浮点除 | 揭盖新增 | mm 级残留（三态安全名单覆盖面） |
| 语料勘误 rowsort | 328 | pks-corpus 仓流程待跑 |

**engine 侧可修矿位 ①②③ 已全部清零**——下次全量复跑预期 err 落到 ~110
（纯 depth250 上游族）+ mm 328（语料侧）。
