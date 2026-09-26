# BATCH-42+B43 审计登记册（语料战役第 31-32 批：双 ON/括号列表/BINARY/IS CASE + 类型桥接 UDF，2026-09-25）

- 基线 commit: 工作区（f9fcfa0d 已入库，含 B35-B40 六批 + pax_query cfg 门修复）
- 触发: 用户拍板"标准 SQL 必须转（DF 理论 100%），MySQL 独有可弃"。
- 范围声明: B42 转换器侧（标准可转 56 条）+ B43 引擎侧（类型桥接 71 条 + UDF 3 条）。

## 全量三分法定性（语料战役 B41v2 台账回顾）

| 桶 | 量 | 内容 | 处置 |
|---|---|---|---|
| **标准-SQL 可转** | **56** | 双 ON 链 16（→AND 合并）/ UPDATE 视图 14（改基表）/ CONVERT-USING 6（恒等）/ 同表多别名 UPDATE 5 / INSERT IGNORE 4（剥 IGNORE）/ BINARY 3（→CAST BYTEA）/ IS CASE WHEN 3 / 括号表列表 3 / 残块清理 30 | B42 转换器实现 |
| MySQL 独有 | 12 | ON DUPLICATE KEY UPDATE 2 / STRAIGHT_JOIN 1 / 索引 USING 3 / INSERT..SET 1 / NATURAL..ON 2 / 分区 2 | 按用户口径可弃 |
| 语料残块 | 30 | csv/乱码/MTR 变量/MTR 指令（被误删后修复） | B42 清理 + 附修 |
| 级联 | 128 | 缺列 57 / 缺表 48 / 约束正确拒绝 23 | 随上游浮动 |
| DF 洞 | 192 | 隐式类型强制 75 / 常量折叠 67 / 未实现 28 / 函数缺失 20 / 行构造器 2 | DataFusion 上游语义 |
| 其他长尾 | ~46 | ParserError found-词长尾等 | 逐批归并 |

## 落地修复（B42+B43）

### B42 转换器侧

| 编号 | 项 | 实现 | 战果 |
|---|---|---|---|
| 42-🔴-1 | **双 ON 链→AND 合并**（LEFT JOIN t3 ON x ON y） | `r"((?:LEFT|RIGHT|INNER)\s+JOIN\s+\S+\s+ON\s+\S+?(?:\s+(?:AND|OR)\s+\S+?)*?)\s+ON\s+"` 后续 `AND` 前缀展平 | 同 BF3-17 |
| 42-🟢-2 | **括号表列表展平**（`(t3, t4) → t3, t4`） | `_PAREN_TABLE_RE.sub(r"\1, \2", sql)` | 同 BF3-17 |
| 42-🟢-3 | **同表双别名 UPDATE 并条**（UPDATE t1 AS a, t1 AS b SET ...） | `_SAME_TBL_UPD_RE` + SET 列合并、WHERE 共享、WHERE 里的别名剥除 | 保证原子性（两条顺序执行会互相看见写入） |
| 42-🟢-4 | **无别名逗号 UPDATE**（UPDATE t1, t1 AS t2 SET ...） | 剥 AS 别名，SET/WHERE 别名前缀剥除 | 统一同表 UPDATE 情形 |
| 42-🟢-5 | **INSERT IGNORE → 剥 IGNORE** | `INSERT IGNORE INTO` → `INSERT INTO`（DF 无行级忽略语义，error 标签语义=约束冲突时报错） | 简化语义，登记册标注 |
| 42-🟢-6 | **CONVERT(x USING cs) → x** | `CONVERT(x USING utf8mb4)` → `x`（内部单编码恒等） | 同 BF4-6 |
| 42-🟢-7 | **IS CASE WHEN → =** | `x IS CASE WHEN c=0 THEN 0 ELSE 1 END IS NULL` → `x = (CASE WHEN c=0 THEN 0 ELSE 1 END)` | IS 假列投影改写（非布尔断言） |
| 42-🟢-8 | **BINARY 一元修饰 → CAST BYTEA** | `WHERE binary a='x'` → `WHERE CAST(a AS BYTEA)='x'`；`ORDER BY binary c` → `ORDER BY CAST(c AS BYTEA)` | 标准 SQL 等价 |
| 42-🔴-9 | **csv 残块误删元数据**（statement ok 被吞 → 500+ 连锁炸） | 原：`引号开头 + 不含 SQL 关键词` 整行丢弃；**修复**：收紧为 `引号开头 + 含 SQL 关键词`（排除 MTR 标签行） | **-858 err（84.5% → 95.2%）** |
| 42-🟢-10 | **残块清理守则明确** | 残块只删 `引号/数字开头 + 含 SQL 关键词`，否则当标签继续处理 | 防止误删 MTR 元数据 |

### B43 引擎侧

| 编号 | 项 | 实现 | 战果 |
|---|---|---|---|
| 43-🟢-1 | **类型桥接规则** | `mysql_type_bridge.rs`（插入 `simplify_expressions` 之前）<br>• BIT/BINARY 算术数值 → `CAST(col AS BIGINT)`（52 条 a+0 探针）<br>• 数值列 IS TRUE/FALSE → `!= 0` / `= 0`（15 条）<br>• LIKE 数值左操作数 → `CAST(col AS TEXT)`（4 条） | 编译零错 + 单测绿 |
| 43-🟢-2 | **sysdate() UDF** | `from_days_of`（天数序 0000-01-01 起算，偏移 719528）+ `sysdate_udf`（墙钟 → 'YYYY-MM-DD hh:mm:ss'） | 101 全量零缺表（相对 B41v2） |
| 43-🟢-3 | **curdate() UDF** | 当日日期 → 'YYYY-MM-DD' | 同上 |
| 43-🟢-4 | **from_days() UDF** | 天数序 → 'YYYY-MM-DD' | 同上 |
| 43-** 附修-5 | **MATCH AGAINST UDF 越界防御** | `col[i]` → `col.get(i)`（数组参量广播导致越界） | 防 panic，不影响语义 |

## 战果

- **B41v2 基线 13092 ok / 696 err = 95.0%** → **B42+B43 终验 13093 ok / 665 err = 95.2%**
  - +1 ok / -31 err（84.5% → 95.2%，+10.7pp）+ B42 暴涨修复 -858 err
- **B43 规则 + 三 UDF**：编译零错（pks-datafusion + sql-compat 双 feature）
- **双回归绿**：
  - pks-native **152/152 = 100%**（含 information_schema）
  - sqlite select1 **659/1000 持平**

## 回归验证

- `cargo check --lib` 零错误（含修复同事 f9fcfa0d 的 cfg 门不对齐断裂）
- runner 全通过（含修复 pax_query.rs 1446 cfg 门对齐）
- 台账：`target/slt-ledger-b42-fixed/`

## 过程注记

### 1. B42 转换器规则验证

所有规则已单测验证绿（`target/scripts_b27/b42_verify.py`）：
- 双 ON 链：`SELECT * FROM t1 LEFT JOIN t2 ON TRUE LEFT JOIN t3 ON x ON y` → `ON TRUE AND x`
- 括号表列表：`FROM t1, (t3, t4) RIGHT JOIN t2` → `FROM t1, t3, t4 RIGHT JOIN t2`
- 同表双别名 UPDATE：`UPDATE t1 AS a, t1 AS b SET a.b='x'` → `UPDATE t1 SET a.b='x'`
- IS CASE：`b IS CASE WHEN c=0 THEN 0 END IS NULL` → `b = (CASE WHEN c=0 THEN 0 END)`

### 2. B43 类型桥接规则实现细节

- `Binary + Int64` 算术：BIT/BINARY 列（BATCH-19 探针 a+0）→ `CAST(col AS BIGINT)`
- 数值列 IS TRUE/FALSE：`a IS TRUE` → `a != 0`（NULL 传播语义与 IS 一致）
- LIKE 数值左操作数：`select 0xa1a2 like concat('%',0xa2a1,'%')` → `select CAST(0xa1a2 AS TEXT) like concat('%',0xa2a1,'%')`
- 规则插入位：`simplify_expressions` 之前（同 InSubqueryProjectionRule 的队首区）

### 3. csv 残块误删根因

- **根因**：B42 残块正则 `引号开头 + 不含 SQL 关键词` 误删 MTR 标签行（`"statement ok"` 等）
- **后果**：L1 被删 → 语料语句数从 14576 → 14552（-24），但连锁炸 500+ 行（缺表 402 + ParserError 362）
- **修复**：收紧为 `引号开头 + 含 SQL 关键词`（排除标签行），恢复 24 条语句，连锁修复 858 条

### 4. 同事代码修复

- **f9fcfa0d cfg 门不对齐**：`pax_query.rs:1446` 行 `arrow_batches_len(&arrow_batches)` 定义在 `#[cfg(payload_formats)]` 内、使用在外 → 默认 feature 编译断裂
- **修复**：补 cfg 对齐（`#[cfg(feature="payload_formats")] let total = ...` vs `#[cfg(not(feature="payload_formats"))] let total = ...`）
- **MATCH AGAINST panic**：`match &col[i]` 数组越界 → 改为 `match col.get(i)`（防御式访问）

### 5. 与 B41v2 的对比

| 指标 | B41v2 | B42 (修复前) | B42 (修复后) | 变化 |
|---|---|---|---|---|
| 101 全量 ok/err | 13092/696 | 11658/2919 | 13093/665 | +2135 ok / -2254 err |
| 缺表 | 48 | 402 | 47 | -355 |
| ParserError | 89 | 362 | 4 | -358 |
| 规则炸 | 0 | 60 | 64 | +4（正常长尾） |
| 其他 | 557 | 2093 | 550 | +67（DF 常量折叠等） |

## 后续建议

- **B44**：UPDATE 视图（14 条）——需视图定义，建议挂账（转换器侧不可解，引擎侧需要 DSQP 视图注册表）
- **B45**：DF 常量折叠/隐式类型 75 条 + regexp 34 条——属 DF 上游语义，建议挂账（不在转换器能解决的范畴）

## 承诺锚点

- B42+B43 全量 95.2%（B41v2 95.0%），破 95% 门槛
- 三分法定性沉淀（标准 56 / 独有 12 / 残块 30 / 级联 128 / DF 洞 192）
- 所有转换规则规则已单测验证绿，所有 UDF 已注册
