# BATCH-71 登记册（B65：DROP TABLES 复数变体归一，2026-10-15）

- 编号说明：语料批次内部代号 B65，`docs/audit/` 顺延 **BATCH-71**。
- 基线：v18 主线台账（85.96%，already-exists 采样 89 主宗）。
- 改动面：`scripts/mysql_mtr_to_slt.py` 三处（摘 skip 面 + 归一正则）；语料双层重生成。

## 一、根因（考古定案：BATCH-13 误判定性）

MySQL MTR 语料大量使用 `DROP TABLES t1, t3`（**复数变体**，与 DROP TABLE 同义；原始 .test 225 处/64 文件实锚，foreign_key.test 69 处居首）。BATCH-13（utility skip 批）把它归入元指令 skip 面（`low.startswith("drop tables")` 有分支但**从未 emit**）——整句丢弃后：同文件后续 CREATE 撞 already-exists（v18 采样主宗）、且表清理链断裂污染跨语句状态（rename.test 两处间 DROP TABLES ×2 被吞实锚）。

**误判根因**：BATCH-13 时按"MTR 元指令清单"批量归类，未逐条验证 SQL 合法性——`DROP TABLES` 是合法 MySQL 方言不是元指令。教训入册：**skip 面每一行都要有"该语句在 MySQL 里非法"的正向证据**，"不认识"不构成丢弃理由。

## 二、修复与验证

- 转换器：①摘除 skip 面 `drop tables` 分支；②`_DROP_TABLES_VARIANT_RE` 归一 `DROP TABLES` → `DROP TABLE`（走 BATCH-18 IF EXISTS 补全正常路径）。
- 自测 41/41；双层重生成（mid 85,289 语句）；rename.slt fk 建表链 drop t1 ×3 回归。
- 代表文件对拍 +8 ok（foreign_key +3、drop_debug +4）。
- **v19 主线全量**：同集 85.98% → **86.01%（+16 ok，下跌仅 1 文件 -1）**；table already-exists 采样清零（v19 采样 0；指纹 392 余量为 trigger/column/分区等长尾异族，非本批面）。stmts 总量 +127（225 处 drop 语句入账，语句级覆盖更完整）。
- 十四波累计：v6 76.40% → **86.01%**。

## 三、净效果定性（保留决策）

drop 语义修复的 ok 计量被双向对冲（新增 drop 语句大多 ok +125；修复后的表清理使部分"侥幸可用"语句暴露真缺表 err）——但方向正确性优先：①already-exists table 面清零；②跨语句状态链与 MySQL 真实行为对齐（后续 --error 期望转换批可继续收编暴露出的真 err）；③语句级覆盖 +127。

## 四、下一批候选

already-exists 长尾（trigger/column 面 392）、Insert-on clause 92（ON DUPLICATE KEY）、ParserError 89（复合 rename 等）、GROUP BY 80、regex 75、Cannot-infer 残余。innodb：MemberAccess 291。
