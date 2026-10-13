# BATCH-61 登记册（B55→顺延：`found: (` 会话用户函数面 + ALTER 单列括号，2026-10-13）

- 编号说明：语料批次内部代号 B55（承接 BATCH-59 §三 候选②、BATCH-60 §五），`docs/audit/` 顺延 **BATCH-61**。
- 基线：v11 台账 `target/slt-ledger-v11-mysql-mtr-b54/`（同集 83.91%，ParserError 1,943，`found: (` 226）。
- 改动面：`scripts/mysql_dialect_normalizer.py`（用户函数映射）+ `scripts/mysql_mtr_to_slt.py`（ALTER 去括）；语料双层重生成（1,321 文件 / 85,087 语句，条数不变=等条数替换）。

## 一、归因与修复

| 形态 | v11 量 | 根因 | 修法 |
|------|--------|------|------|
| `user()/current_user()/session_user()/system_user()` | 186（`found: (` 主宗，70/76 采样实锚） | DF sqlparser 对保留字带括号调用直接 ParserError；无括号形态也 No field（引擎未注册，external.rs 0 处） | normalizer v1.10：→ `'root@localhost'` 字面量（SLT 语境无对账面；MySQL `'root'@'localhost'` 复合引号形态 DF 词法器拒收 AtSign——首版踩坑探针实证后改单字符串） |
| `current_role()` | 28 | 引擎无角色面 | → NULL（`charset(current_role())` 嵌套调用自然可算） |
| `ALTER TABLE t ADD [COLUMN] (col type)` 单列括号 | 25 普查 | MySQL 复数括号形态 DF "Expected: identifier, found: (" | strip_dialect_tail2 内单列去括；**复数括号（逗号分隔）保守不碰** |

**首版踩坑自纠两处**：① `'root'@'localhost'` 字面量撞 DF AtSign 词法（探针 "No infix parser for token AtSign"）→ 改 `'root@localhost'`；② 去括逻辑初写在 flush 游离位置不可单测 → 收进 `strip_dialect_tail2` 本体。

## 二、验证与全量

- 单测：用户函数 5/5 + ALTER 去括 3/3；自测 41/41 + 14/14；端到端探针（字面量 WHERE 比较/charset 嵌套）4/4。
- 9 代表文件对拍（v11→B55）：plugin_auth +22（23 err→1）、roles +13、rename_roles +4、tablespace 系 +2、invalid_collation -1（字面量语义近似已知代价）——净 +42。
- **v12 全量**（台账 `target/slt-ledger-v12-mysql-mtr-b55/`）：同集 1,306 文件 83.91% → **84.22%（+0.31pp，+216 ok）**；err 10,132 → 9,935（-197）；下跌仅 2 文件各 -1；指纹：`found: (` 226→20、current_role 28→12、ParserError 1,943→1,726。
- 六波累计：v6 76.40% → v8 80.29% → v9 80.77% → v10 82.94% → v11 83.91% → **v12 84.22%**。

## 三、跑批基建：假快照短路缺陷发现与接力器加固

- v12 round 1 出现**"rc=0 但 1.7s 只收 540 文件"异常**：round 0 被 taskkill 时 runner 收尾钩子把**回载态总账**（含 resume done 集，1310 全集）落进主目录 latest——下轮 RESUME 优先读主目录（`load_resume_state` 主目录优先于 partial，ts 更大）→ done 集≈全集 → 全跳过 1.7s 假完成收尾。
- 加固：接力器每轮起跑前**清空主目录**（真数据恒在 partial 增量），一轮跑完剩余全集（1,307 文件，零挂死）。runner 侧根修建议：taskkill/异常收尾落盘的台账**不得含 resume 回载的 done 集**（打标区分"真实执行"与"回载并入"）。
- 本轮接力器零挂死（skip 11 文件版）；v11 的 4 个临时 skip 文件未续用（innodb_pk_extension_off 重新入跑并正常完成）。

## 四、v12 剩余 err 结构（9,935 条）

Top：already exists 238、t1 not found 234+112（跨文件真依赖）、type_coercion 190、`found: (` 残余 20、Unsupported astnode 133、Inconsistent data length 120、Physical plan 110、函数面（weight_string 76/aes_encrypt 72/encode 77）、regex 75。下一批候选：① 跨文件 fixture 展开（~580 条，工程量大需规划）；② type_coercion arith 面（引擎侧）；③ 函数注册面（引擎侧立项：weight_string/aes_encrypt 有 MySQL 语义可依）。
