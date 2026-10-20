# BATCH-100：serial 自增标志丢失根修——文本回查词边界缺陷

> 2026-10-20 深夜。BATCH-99 挂起项收口：非 id 命名 serial 列
> （`a serial PRIMARY KEY`）建表通过但自增回填不发生。根因不是 entity
> 序列化链丢标志，而是 **BATCH-99 加的文本回查首命中缺陷**。修后
> probe_serial 系 **3/3 query 全绿**（此前 0/3）；bit/truncate 复跑零回归
> （bit 17 维持、truncate stmt_err 58→30 再降 28）。

## 一、现象与误判

- `CREATE TABLE sy (a serial PRIMARY KEY, b text)` + `INSERT INTO sy (b)
  VALUES ('x')` + `SELECT a, b` → 只回 `[x]`，a 列缺失。
- `INSERT (a,b) VALUES (NULL,'x')` → "Primary key 'a' cannot be NULL" =
  `prepare_row_for_insert` 的 is_auto 判定失败（insert_main.rs:264 读
  `f.auto_increment`）。
- 初判方向（B99 §二）是"create_table→register_entity→persist 链丢标志"——
  **排查链全部排除**：router 建表装配回查→FieldDef→engine create_table
  （原样 insert）→register_entity（原样 insert）→PaxTable field_names
  （entity.fields 映射）→persist_insert_batch（values_to_compact 按
  field_names 对位）全链无副作用。

## 二、真正根因：`sql_upper.find(&col_up)` 首命中

B99 的回查代码取 `sql_upper.find(列名大写)` 的**第一个**命中位置——
列名 `a`（单字母）在 `CREATE TABLE sy (a serial ...)` 里第一个命中是
**`TABLE` 的 A**，其后文本含 `(` → `between.contains('(')` → 拒绝置位
→ `auto_increment` 恒 false。`id` 命名的探针通过纯属巧合（"ID" 无更早
命中）。

**修法**：词边界候选遍历——逐个 `find` 候选位，要求候选**左侧**字符非
标识符字符（行首/空白/逗号/括号），右侧同样；通过后才查 serial 关键字
与 between 拦截。命中即断；未通过则推进到下一候选。

## 三、验证

| 探针 | 修复前 | 修复后 |
|---|---|---|
| `probe_serial.slt`（批量两行 `(b) VALUES('x'),('y')`） | a 列缺失 | **3/3 query pass** |
| `probe_serial5.slt`（两次独立 INSERT 自增连续 1,2） | a 列缺失 | pass |
| `probe_serial6.slt`（显式 NULL = 自增分配语义） | "PK cannot be NULL" | pass |
| identity.slt（HEAD）复跑 | ok 85 | ok 85 持平；serial 域残差清零（剩余为 OVERRIDING 解析，独立面） |
| bit/truncate 回归 | — | bit 17 持平、truncate stmt_err 58→30（-28，serial 兜底连带解锁 DEFAULT VALUES 夹具） |

## 四、改动

- `crates/pks-datafusion/src/router/route.rs`：serial 文本回查加词边界
  候选遍历（约 +25 行）。

## 五、教训

1. **`str::find` 首命中 ≠ 词命中**：对"文本回查 SQL 语句"这类模式，
   列名/表名的子串匹配必须带词边界（左右非标识符字符），否则单字母
   列名/短表名必踩。BATCH-31 的 AUTO_INCREMENT 兜底（route.rs:2736 附近）
   有同款潜在缺陷（`sql_upper.find(&col_up)`），本批顺手核对了它的调用
   形态——AUTO_INCREMENT 关键字长（14 字母）撞子串概率低，但同一表多列
   或列名是别列前缀时仍可能错位；登记同款修复候选。
2. **排查先证伪"写入丢数据"再查"标志丢失"**：本轮先沿 entity 序列化链
   走了一圈（register_entity/PaxTable/persist 全排除），实际应先对比
   `id` 命名（通过）与非 id 命名（失败）的**唯一差异**——差异不在链上，
   在回查的子串匹配上。
3. **探针要覆盖命名变体**：serial 探针首版只测了 `id` 命名，恰好绕过
   缺陷；B99 §二的"验证边界"声明就是被这个巧合骗了。功能探针至少要有
   一个"最坏命名"（单字母/与关键字同前缀）用例。
