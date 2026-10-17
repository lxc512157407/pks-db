# BATCH-87 登记册（sysvars v4 重跑 + 124 条全量定性 + persisted_variables 列补齐，2026-10-17）

- 编号说明：sysvars 线 B85 后全量复跑与剩余错误全量定性收口
- 改动面：`scripts/mysql_mtr_to_slt.py`（sys 表列清单 +1 行）+ 2 语料文件手改（列清单修复不追溯已生成产物）

## 一、sysvars v4 全量（B85 生效后，739/739 零熔断）

**stmt ok 2,293/2,894 = 79.2%**（v3 基线 78.3% → +0.9pt；err 150→**124**）

## 二、124 条剩余错误全量定性（三态处置）

| 簇 | 条数 | 定性 | 处置 |
|---|---|---|---|
| 主键 NULL/缺省拒绝 | 46（42 External + 4 DSQP） | **MySQL 非严格 sql_mode 语义**（PK int 缺列 INSERT 隐式 0+警告；PKS 严格拒绝）——max_sort_length 36/div_precision 6/query_prealloc 4 | 挂账产品决策：引擎更严格是正确行为，硬改反退化 |
| ParserError | 13 | MySQL 8.0 专有语法（ALTER INSTANCE ROTATE/RELOAD TLS、START REPLICA、`_latin2'x'` 引导符）+ **转换器粘连实锚**（`charcharacter`=char+character 粘连、悬空逗号、LOAD DATA 残句） | 语料转换器缺陷清单（与 $$ 尸块同族），不修引擎 |
| persisted_variables 缺列 | 4 | 转换器 `_SYS_TABLE_COLS` 清单漏表 → unused 兜底单列 → variable_name 引用炸 | **本批修**：清单补 4 列（variable_name/variable_value/set_time/set_source，MySQL 8.0 官方列集）+ 2 文件手改；验证 12/12 全 ok |
| explain straight_join 自 join | 6 | DF 能力面（EXPLAIN + STRAIGHT_JOIN + 自 join 别名限定列） | DF 能力缺口清单 |
| type_coercion IN 大列表 | 4 | DF 类型收窄面 | 同上 |
| update-limit / CREATE 专有 / DROP 变体 | 12 | DF/引擎能力面 | 同上 |
| 主键 duplicate / serial / 杂项 | 39 | 语义级长尾 | 逐条看需再跑 |

## 三、修复明细

- `mysql_mtr_to_slt.py` `_SYS_TABLE_COLS` 补 `persisted_variables` 行（后续重转语料自动生效）
- 语料 `debug_a_global_flagset_basic.slt` / `table_open_cache_triggers_basic.slt` 各 2 处：`from (select null as unused) persisted_variables` → 4 列派生表（与转换器生成形态一致）
- 验证：两文件 12 stmts 全 ok（此前 4 err）

## 四、本日 sysvars 演化总账

78.3%（v3）→ 79.2%（v4，B85 两刀 +persisted）——err 150→124→120（当前引擎重跑将落此数）
