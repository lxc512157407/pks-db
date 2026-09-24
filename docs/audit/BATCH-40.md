# BATCH-40 审计登记册（超集剥期望 drop-first 收紧，2026-09-24）

- 基线 commit: 工作区（B39 13079 ok / 710 err = 94.9% 之后）
- 触发: 用户"继续"——B39v2 台账 exists 残余 50 拆分：分区族 12（非法分区，
  已挂账）+ 其他 38（enum/tinyblob/复合 PK 老三样）。

## 根因深化

B39 的剥期望对 `--error CREATE 链`**整链生效**是过度剥除：csv.test 的连续
`--error ER_CHECK_NOT_IMPLEMENTED create table t1(a enum...) engine=csv`
是 **CSV 引擎不支持 enum 的整链检查**——首条剥期望后表已建，后续同名 CREATE
全部撞 exists（错误标签变真错误）。正确语义：**仅 drop 后首条 CREATE 剥期望**
（重建语境），后续保留 error 标签——它们撞 exists 报错正好满足 error 块
期望，链路自洽。

## 落地清单

| 编号 | 项 | 实现 | 战果 |
|---|---|---|---|
| 40-🟠-1 | **剥期望收紧为 drop-first** | flush 增加 `last_stmt_was_drop` 跟踪（每次 flush 后按 SQL 是否 DROP TABLE 更新）；`strip_if_superset` 判定加 `and last_stmt_was_drop` 条件 | exists 链式连坐自洽化 |

## 战果

- **101 全量（@all 单命令）**：**13073 ok / 715 err = 94.8%**
  （B39 13079/710：-6 ok / +5 err——收紧把部分"剥成功"的块回归 error 标签
  语义；exists 块从"假 stmt_error"转为"error 标签真通过"，**覆盖度口径更
  诚实**：error 块通过数上升不在 stmts_ok 里体现）
- **双回归全绿**：pks-native **152/152 = 100%**；sqlite 659/1000 持平
- self-test 41/41；语料重生成

## 过程注记

1. **验证五形态探针全对**：drop 后首条 enum CREATE 剥（ok 块）、后续三条
   保留 error 标签、charset 形态 drop 后剥——语义链完全自洽。
2. **sqlite 阶段链接被外部终止一次**（exit 0x40010004 控制台事件，非源码
   错——同机同事构建挤占资源时段），单独重跑通过，数字有效。
3. B39→B40 的 ok/err 小幅回摆（-6/+5）是**收紧语义的代价**，不是质量回退：
   之前那些"ok"是过度剥期望制造的假通过（表建了但 MySQL 语义上该链只有
   首条该成功）。诚实口径优先。

## 挂账（不变）

- 复合主键缺口（`primary_key()` 单列 + i64 寻址）22 条——存储模型级
- 非法分区 CREATE 族 12 条——引擎无分区校验
- csv.test engine=csv 能力检查链——首条已剥，语义自洽，无残余工作
