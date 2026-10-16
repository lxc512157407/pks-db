# BATCH-85 登记册（sysvars 收尾两刀：mysql 日志表 truncate noop + TEXT(n) 类型映射，2026-10-17）

- 编号说明：sysvars 线修复（BATCH-78 交接的分诊表执行）；前置事实修正：重跑后 err 已从 150 条消化到 41 条（引擎近两日多批收编，ROLE 语句面已归零）
- 改动面：route.rs Truncate 分支 noop + sql-compat ddl.rs 转译器 noop + type_map.rs TEXT(n) 臂

## 一、修复一：mysql.slow_log / mysql.general_log truncate noop（5 条）

**定位过程（三层实锚）**：
1. 首版 noop 挂 route.rs Truncate 分支按限定名 `["mysql","slow_log"]` 匹配——未生效；
2. ddl.rs 转译器分支加 trace——零命中（排除该层）；
3. route 分支加 trace——**命中且打出 `tables=["mysql__slow_log"]`**：名字在进入 route 前已被上层归一成 `mysql__slow_log`（点→双下划线），限定名匹配永不命中。

**修复**：route.rs Truncate 分支按归一名 `[t] if t=="mysql__slow_log"|"mysql__general_log"` 匹配 → 返回 ok noop（DSQP 响应）；ddl.rs 转译器同款 noop 兜底（防未来直译路径覆盖）。语义：PKS 无 MySQL 服务端日志面，truncate 日志表 = "清空即语义"的预期成功。

**教训**：跨层名字归一（`mysql.slow_log`→`mysql__slow_log`）发生在我匹配之前——修 noop 前先 trace 打出**该层实际收到的名字**，别按 SQL 原文形态写匹配。

## 二、修复二：TEXT(200) 带长度类型映射（1 条 + 级联）

sqlparser 0.62 对 `TEXT + 修饰符` 解析为 `DataType::Custom("TEXT", [200])`（无修饰才是 `Dt::Text`，已在映射）——type_map 补 Custom 臂 `text` → FieldType::String（MySQL 语义：长度仅存储分档，值域无差异）。query_prealloc_size_func.slt:4 建表败根因。

## 三、验证（worktree 干净基线，避开同事 jsonpath 中间态）

- 4 目标文件（query_prealloc_size/slow_query_log_func/myisam/sha256_password）：stmt err **10→5**，ok 16→**21**
- slow_log/general_log 残留 **0**；TEXT(200) 残留 **0**
- 剩 5 条 err 为该文件组真实能力面（connection_id() 缺函数等），非本批目标

## 四、剩余 41-6=35 条矿位（下批候选）

主键 NULL 14（产品决策）/ 缺列 9（information_schema 补列）/ 解析面 6（collation 前缀等）/ 杂项 6（temporary 表、SET 语句、updatable views 等）
