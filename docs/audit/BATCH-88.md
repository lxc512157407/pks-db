# BATCH-88：WHERE 除法盲区 + GROUP BY 限定名自由列（v8 残留矿前两刀）

> 2026-10-18。基线：BATCH-84 矿位清单①②。两刀均并入 master
>（c765a907d / c02186aa8）。（BATCH-87 编号已被 sysvars v4 线占用，本批顺延 88。）

## 第一刀：WHERE 除法改写盲区（v8 残留 Divide-by-zero 28 条全清）

### 根因（三层）
1. `wrap_int_div_truncate` 遍历入口只走**投影**——原注释"WHERE/HAVING 里的除法
   不在此面"的假设被 v8 全量证伪：28 条除零 err **全部**在 WHERE 的
   BETWEEN/IN 里（literal-0 分母形态 `col0 / 0`、`col0 / + ( 0 )`、`col2 / - 0`）。
2. `rewrite_dynamic_division`（三态改写）同样只遍历投影。
3. **下钻断链真根因**：`expr_sub_exprs_mut/imm` 无 `Between`/`InList` 分支——
   walk 进入 BETWEEN/IN 容器即返回空子节点，体内除法不可达。

### 三刀补齐
- wrap 入口扩 `sel.selection`（静态 int 面 CAST+NULLIF(0) 防护覆盖 WHERE）；
- 三态改写同扩 WHERE（SQLite int/0=NULL 与 CASE NULL 分支同语义）；
- `expr_sub_exprs_mut/imm` 补 `Between`/`InList` 容器分支（可变+不可变同步）。

### 验收
6 文件抽验（slt_good_116/120/63/32/14/72）：**残余 Divide-by-zero = 0**，
slt_good_32 err 3→0；其余族不动（depth250/GROUP BY 属后续矿）。

## 第二刀：GROUP BY 限定名自由列双轨匹配（26 条全清）

### 根因
B68 的自由列 any_value 包裹器用**尾段单轨**匹配分组列：`GROUP BY tab0.col1`
时投影 `cor0.col1` 尾段 `col1` 命中 → 误判分组列跳过包裹；**DF 按全名严格
校验**直接拒。v8 全量 26 条 GROUP BY 自由列 err 100% 此形态
（`COALESCE(literal, 跨表限定列)` 混排）。

### 修复：GroupCols 双轨
- tails 尾段集：非限定名宽松匹配（单表场景 SQLite 语义，行为不变）；
- full 全名集：限定名精确匹配（DF 校验口径）——跨表限定列（尾段撞名全名
  不同）→ 包 any_value（组内任取，与 SQLite"任取行值"语义对应）。

### 契约变更记录
既有测试 `qualified_col_matched_by_tail_segment` 锁的旧契约（尾段对齐免包）
正面冲突——按纪律审视：**源码判定在多表场景是错的**（26 条 err 实锚），
测试锁的是错误行为 → 更新契约为"全名精确免包"，测试注释记录变更原因。
（B68 单表假设在 v6b 语料成立，v8 多表形态证伪——不是测试写错，是契约升级。）

### 验收
6 文件抽验（slt_good_0/1/5/13/4/12）：**残余 GROUP BY err = 0**，mm 全 0，
slt_good_1 err 4→0。60 测试绿。

## v8 矿位进度
| 矿位 | v8 残留 | 修后 | 状态 |
|---|---|---|---|
| 整数除零（WHERE） | 28 | 0 | ✅ 第一刀 |
| GROUP BY 自由列 | 26 | 0 | ✅ 第二刀 |
| duplicate field | 18 | 18 | 未动 |
| depth250 上游 | ~110 | ~110 | 挂账上游（v9 实验证明文本改写无解） |
| 语料勘误（rowsort 348） | 328 | 328 | pks-corpus 仓待勘 |

## 工程教训（本批新沉淀）
- **改写器遍历范围 = 语义覆盖范围**：投影改写器不加 WHERE 入口就永远够不到
  WHERE——两个除法改写器同犯（历史注释把"语料全在投影"当永久事实）。
- **下钻容器的完备性是 silently broken**：Between/InList 缺分支不报错，
  walk 静默断链——新增表达式容器类型时同步补 expr_sub_exprs_* 两兄弟。
- **宽松匹配策略要对齐校验器口径**：SQLite 尾段宽松 ≠ DF 全名严格，
  兼容层匹配策略必须按 DF（被兼容方）的口径设计，宽松侧留给来源方言。
