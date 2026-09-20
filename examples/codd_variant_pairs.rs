//! plan55 Phase 4a：CODDTest 规则版对拍生成器（模式 A 双路由对拍 → 自动生成的规模化路径）。
//!
//! 定位：**不是 fuzzing**——生成确定性等价变体对（Q, Q'），oracle 零期望值：
//! 同一语义两种形态在 PKS 引擎上必须得到同一结果。三层规则（CODDTest 2501.11252 裁决的本地化）：
//! - R1 谓词常量化：恒等列谓词 ↔ 常量谓词 / 非 NULL 域上的恒等展开（CODDTest 核心）
//! - R2 路由形态对：简单投影（DSQP 侧）↔ 别名投影（translator 拒绝 DSQP 强制 DataFusion）
//!   ——同数据两通道必须看到同一结果，模式 A 的自动化
//! - R3 布尔重写：`IS TRUE` ↔ `= true`、`IN (...)` ↔ `OR` 展开、`COUNT(*)` ↔ `COUNT(非空列)`
//!
//! Phase 4b 扩规则（R4-R7 + 异构面，2026-09-20）：
//! - R4 JOIN 等价：INNER JOIN ↔ 逗号等值（两侧均 DF——is_complex_statement 守卫）
//! - R5 子查询展开：IN (SELECT...) ↔ OR / 半连接 / EXISTS；NOT IN 空域三值逻辑
//! - R6 窗口↔相关子查询：COUNT/SUM/MAX OVER (PARTITION) ↔ 相关标量子查询；
//!   ROW_NUMBER/RANK（distinct 域）↔ COUNT(≤/＜) 计数
//! - R7 字符串恒等：UPPER∘UPPER、LENGTH/空串、TRIM、CONCAT 单位元（域论证见各条 note）
//! - 异构面：hetero_t（VARCHAR 主键 + 负数/交错 key 域，防同构表掩盖跨表污染）、
//!   child_t（users 外键子表含孤儿行与 NULL 外键——R5 半连接语义非平凡化）
//!
//! 整值约束过滤器（spec §1.4 双通道禁令的机械化）：本生成器只构造
//! COUNT / MIN / MAX / 整值 SUM / 整数列投影场景——变体对两侧输出恒整值，
//! 杜绝通道漂移的非整值浮点假阳性。
//!
//! 基线验收（plan55 Phase 4a）：对 4 张场景表（users/types_t/upd_t/upd_split）
//! 生成 ≥50 变体对全部执行，基线 = 0 mismatch；每条 mismatch = 发现 bug，
//! 归因到规则编号与路由路径，入 BATCH 册。
//!
//! 运行：`cargo run --example codd_variant_pairs --features sql-full --release`
//! （独立 example，不进 CI 主路径；跑批结果人工裁决后落 plan55 日志。）
//!
//! 注：plan55 原定 crates/pks-engine/examples/，因 PksSqlRouter/Principal
//! 仅 root crate 导出（pks-engine 无此依赖），落 root examples/（bloom_point_lookup.rs 同款先例）。

use pks_db::auth::{scope_principal, Principal};
use pks_db::PksDb;
use serde_json::Value;
use std::sync::Arc;

/// 场景 schema + 数据（与 corpus/pks-native 语料同源复刻；upd_split 额外带
/// 恒等复制列 val2 = val——R1 谓词常量化的载体。NULL 面刻意保留：IS NULL/
/// NULL 传播是变体生成的经典陷阱，对拍必须覆盖）。
const SETUP: &[&str] = &[
    "CREATE TABLE users (id BIGINT PRIMARY KEY, name VARCHAR, age BIGINT)",
    "INSERT INTO users VALUES (1, 'alice', 30), (2, 'bob', 25), (3, 'carol', 35)",
    "CREATE TABLE types_t (id BIGINT PRIMARY KEY, ti BIGINT, tf DOUBLE, ts VARCHAR, tb BOOLEAN)",
    "INSERT INTO types_t VALUES (1, 100, 1.5, 'hello', true)",
    "INSERT INTO types_t VALUES (2, -200, -2.25, 'world', false)",
    "INSERT INTO types_t VALUES (3, 0, 0.0, '', NULL)",
    "INSERT INTO types_t VALUES (4, NULL, NULL, NULL, true)",
    "CREATE TABLE upd_t (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT)",
    "INSERT INTO upd_t VALUES (1, 'a', 10), (2, 'b', 20), (3, 'b', 30)",
    "CREATE TABLE upd_split (id BIGINT PRIMARY KEY, grp VARCHAR, val BIGINT, val2 BIGINT)",
    "INSERT INTO upd_split VALUES (1, 'a', 10, 10), (2, 'b', 20, 20), (3, 'b', 30, 30), (4, 'a', 20, 20)",
    "INSERT INTO upd_split VALUES (5, 'c', NULL, NULL), (6, 'c', 40, 40)",
    // Phase 4b 异构面：VARCHAR 主键 + 负数/零/交错插入序的 qty 域 + tag 含 NULL；
    // qty2 恒等复制列（R1 载体）。异构 key/列集防"同构表掩盖跨表污染"（7-🔴-1 教训）。
    "CREATE TABLE hetero_t (code VARCHAR PRIMARY KEY, qty BIGINT, qty2 BIGINT, tag VARCHAR)",
    "INSERT INTO hetero_t VALUES ('k9', -5, -5, 'x'), ('k2', 10, 10, 'y'), ('k7', -3, -3, NULL)",
    "INSERT INTO hetero_t VALUES ('k4', 0, 0, 'z'), ('k1', 25, 25, 'w')",
    // Phase 4b 外键子表：uid 引用 users(id)，uid=9 孤儿行（无父行）+ uid NULL 行
    // ——R5 半连接/NOT IN 的非平凡语义面（去重/三值逻辑/空域）。
    "CREATE TABLE child_t (id BIGINT PRIMARY KEY, uid BIGINT, score BIGINT)",
    "INSERT INTO child_t VALUES (1, 1, 85), (2, 1, 92), (3, 2, 60), (4, 3, 78)",
    "INSERT INTO child_t VALUES (5, 9, 55), (6, NULL, 70)",
];

/// 变体对：(规则编号, 侧A SQL, 侧A投影列, 侧B SQL, 侧B投影列, 说明)。
/// 投影列按名取值拼行元组（两侧键名可不同——R2 别名投影），行多重集排序后比对。
/// 全部构造保证输出恒整值/字符串/NULL（整值约束过滤器，无浮点断言）。
struct Pair {
    rule: &'static str,
    sql_a: &'static str,
    cols_a: &'static str,
    sql_b: &'static str,
    cols_b: &'static str,
    note: &'static str,
}

macro_rules! pair {
    ($rule:expr, $a:expr, $ca:expr, $b:expr, $cb:expr, $note:expr) => {
        Pair { rule: $rule, sql_a: $a, cols_a: $ca, sql_b: $b, cols_b: $cb, note: $note }
    };
}

fn variants() -> Vec<Pair> {
    let mut v = Vec::new();

    // ===== R2 路由形态对：简单投影（DSQP）↔ 别名/表达式投影（强制 DF）=====
    // users：PK 等值 / varchar 等值 / 范围 / 全表
    v.push(pair!("R2", "SELECT id, age FROM users WHERE id = 1", "id,age",
                      "SELECT id, age + 0 AS a FROM users WHERE id = 1", "id,a",
                      "PK 等值谓词：DSQP 点查 vs DF 表达式投影"));
    v.push(pair!("R2", "SELECT id, age FROM users WHERE name = 'bob'", "id,age",
                      "SELECT id, age + 0 AS a FROM users WHERE name = 'bob'", "id,a",
                      "VARCHAR 等值谓词双通道"));
    v.push(pair!("R2", "SELECT id, age FROM users WHERE age >= 25", "id,age",
                      "SELECT id, age + 0 AS a FROM users WHERE age >= 25", "id,a",
                      "范围谓词双通道"));
    v.push(pair!("R2", "SELECT id, age FROM users", "id,age",
                      "SELECT id, age + 0 AS a FROM users", "id,a",
                      "全表投影双通道"));
    // types_t：NULL 面投影（ti 含 NULL）
    v.push(pair!("R2", "SELECT id, ti FROM types_t", "id,ti",
                      "SELECT id, ti + 0 AS t FROM types_t", "id,t",
                      "NULL 列表达式投影：NULL 传播必须双通道一致"));
    v.push(pair!("R2", "SELECT id, ti FROM types_t WHERE ti IS NULL", "id,ti",
                      "SELECT id, ti + 0 AS t FROM types_t WHERE ti IS NULL", "id,t",
                      "IS NULL 谓词双通道"));
    v.push(pair!("R2", "SELECT id, ti FROM types_t WHERE ti > 0", "id,ti",
                      "SELECT id, ti + 0 AS t FROM types_t WHERE ti > 0", "id,t",
                      "正数过滤双通道"));
    // upd_t / upd_split：varchar + 范围
    v.push(pair!("R2", "SELECT id, val FROM upd_t WHERE grp = 'b'", "id,val",
                      "SELECT id, val + 0 AS v FROM upd_t WHERE grp = 'b'", "id,v",
                      "update_split_repro 模式 A 的生成器同款"));
    v.push(pair!("R2", "SELECT id, val FROM upd_split WHERE grp = 'b'", "id,val",
                      "SELECT id, val + 0 AS v FROM upd_split WHERE grp = 'b'", "id,v",
                      "多行组过滤双通道"));
    v.push(pair!("R2", "SELECT id, val2 FROM upd_split WHERE val >= 20", "id,val2",
                      "SELECT id, val2 + 0 AS w FROM upd_split WHERE val >= 20", "id,w",
                      "恒等列投影双通道"));
    v.push(pair!("R2", "SELECT id FROM upd_split WHERE val2 IS NULL", "id",
                      "SELECT id + 0 AS i FROM upd_split WHERE val2 IS NULL", "i",
                      "NULL 复制列 IS NULL 双通道"));
    v.push(pair!("R2", "SELECT id, age FROM users WHERE age = 25 OR age = 35", "id,age",
                      "SELECT id, age + 0 AS a FROM users WHERE age = 25 OR age = 35", "id,a",
                      "OR 复合谓词双通道"));
    v.push(pair!("R2", "SELECT id, tf FROM types_t WHERE tf IS NULL", "id,tf",
                      "SELECT id, tf + 0 AS f FROM types_t WHERE tf IS NULL", "id,f",
                      "浮点列 IS NULL 双通道（输出仅 id/f 的 NULL 面）"));
    v.push(pair!("R2", "SELECT id FROM types_t WHERE ts = ''", "id",
                      "SELECT id + 0 AS i FROM types_t WHERE ts = ''", "i",
                      "空串等值谓词双通道（投影走表达式侧）"));
    v.push(pair!("R2", "SELECT id, val FROM upd_t WHERE val > 15", "id,val",
                      "SELECT id, val + 0 AS v FROM upd_t WHERE val > 15", "id,v",
                      "严格大于范围双通道"));
    v.push(pair!("R2", "SELECT id, val FROM upd_split WHERE grp = 'a' AND val >= 10", "id,val",
                      "SELECT id, val + 0 AS v FROM upd_split WHERE grp = 'a' AND val >= 10", "id,v",
                      "AND 复合谓词双通道"));
    v.push(pair!("R2", "SELECT id, ti FROM types_t WHERE ti <= 0", "id,ti",
                      "SELECT id, ti + 0 AS t FROM types_t WHERE ti <= 0", "id,t",
                      "含负数与零的范围双通道"));

    // ===== R3 布尔重写对 =====
    v.push(pair!("R3", "SELECT id FROM types_t WHERE tb IS TRUE", "id",
                      "SELECT id FROM types_t WHERE tb = true", "id",
                      "IS TRUE ↔ = true（true/false/NULL 三态面）"));
    v.push(pair!("R3", "SELECT id FROM types_t WHERE tb IS NOT TRUE", "id",
                      "SELECT id FROM types_t WHERE tb <> true OR tb IS NULL", "id",
                      "IS NOT TRUE ↔ 三值逻辑标准展开"));
    v.push(pair!("R3", "SELECT id FROM types_t WHERE tb IS FALSE", "id",
                      "SELECT id FROM types_t WHERE tb = false", "id",
                      "IS FALSE ↔ = false"));
    v.push(pair!("R3", "SELECT id FROM types_t WHERE tb IS NOT FALSE", "id",
                      "SELECT id FROM types_t WHERE tb <> false OR tb IS NULL", "id",
                      "IS NOT FALSE ↔ 三值逻辑标准展开"));
    v.push(pair!("R3", "SELECT id FROM users WHERE age IN (25, 30)", "id",
                      "SELECT id FROM users WHERE age = 25 OR age = 30", "id",
                      "数值 IN ↔ OR 展开"));
    v.push(pair!("R3", "SELECT id FROM upd_t WHERE grp IN ('a', 'b')", "id",
                      "SELECT id FROM upd_t WHERE grp = 'a' OR grp = 'b'", "id",
                      "VARCHAR IN ↔ OR 展开"));
    v.push(pair!("R3", "SELECT id FROM upd_split WHERE id IN (1, 3, 5)", "id",
                      "SELECT id FROM upd_split WHERE id = 1 OR id = 3 OR id = 5", "id",
                      "PK 三值 IN ↔ OR 展开"));
    v.push(pair!("R3", "SELECT id FROM users WHERE age NOT IN (25)", "id",
                      "SELECT id FROM users WHERE age <> 25", "id",
                      "非 NULL 列 NOT IN ↔ <> 单值"));
    v.push(pair!("R3", "SELECT id FROM upd_split WHERE grp IN ('b') AND val IN (20, 30)", "id",
                      "SELECT id FROM upd_split WHERE grp = 'b' AND (val = 20 OR val = 30)", "id",
                      "复合 IN ↔ OR 展开"));

    // ===== R3 聚合面（COUNT(*) ↔ COUNT(非空列)；COUNT(col) 忽略 NULL）=====
    v.push(pair!("R3", "SELECT COUNT(*) FROM users", "COUNT(*)",
                      "SELECT COUNT(id) FROM users", "COUNT(id)",
                      "COUNT(*) ≡ COUNT(非空 PK)"));
    v.push(pair!("R3", "SELECT COUNT(*) FROM types_t WHERE tb IS TRUE", "COUNT(*)",
                      "SELECT COUNT(id) FROM types_t WHERE tb = true", "COUNT(id)",
                      "谓词聚合：IS TRUE ↔ = true × COUNT"));
    v.push(pair!("R3", "SELECT COUNT(*) FROM types_t", "COUNT(*)",
                      "SELECT COUNT(id) FROM types_t", "COUNT(id)",
                      "含 NULL 行表的 COUNT(*) ≡ COUNT(PK)"));
    v.push(pair!("R3", "SELECT COUNT(ti) FROM types_t", "COUNT(ti)",
                      "SELECT COUNT(*) FROM types_t WHERE ti IS NOT NULL", "COUNT(*)",
                      "COUNT(col) ≡ COUNT(*) + IS NOT NULL"));
    v.push(pair!("R3", "SELECT COUNT(val2) FROM upd_split", "COUNT(val2)",
                      "SELECT COUNT(*) FROM upd_split WHERE val2 IS NOT NULL", "COUNT(*)",
                      "NULL 复制列的 COUNT 忽略 NULL"));
    v.push(pair!("R3", "SELECT MIN(age) FROM users", "MIN(age)",
                      "SELECT MIN(age) + 0 AS m FROM users", "m",
                      "MIN 恒整值：裸聚合 vs 表达式包裹（通道对拍）"));
    v.push(pair!("R3", "SELECT MAX(ti) FROM types_t", "MAX(ti)",
                      "SELECT MAX(ti) + 0 AS m FROM types_t", "m",
                      "MAX 含 NULL 列恒整值（NULL 忽略）双通道"));
    v.push(pair!("R3", "SELECT SUM(ti) FROM types_t", "SUM(ti)",
                      "SELECT SUM(ti) + 0 AS s FROM types_t", "s",
                      "SUM 逐 case 论证整值：100-200+0=-100（NULL 忽略）"));
    v.push(pair!("R3", "SELECT MIN(age) AS lo1, MAX(age) AS hi1 FROM users WHERE age > 20", "lo1,hi1",
                      "SELECT MIN(age) AS lo, MAX(age) AS hi FROM users WHERE age > 20", "lo,hi",
                      "多聚合列别名命名面（别名不影响值，两侧 DF）"));
    v.push(pair!("R3", "SELECT COUNT(*) FROM upd_split WHERE val = val2 AND val IS NOT NULL", "COUNT(*)",
                      "SELECT COUNT(*) FROM upd_split WHERE val IS NOT NULL", "COUNT(*)",
                      "非 NULL 域上恒等列 val=val2 恒真"));
    v.push(pair!("R3", "SELECT COUNT(ts) FROM types_t", "COUNT(ts)",
                      "SELECT COUNT(*) FROM types_t WHERE ts IS NOT NULL", "COUNT(*)",
                      "空串非 NULL：COUNT(ts)=4（含空串行）"));
    v.push(pair!("R3", "SELECT SUM(val) FROM upd_t", "SUM(val)",
                      "SELECT SUM(val) + 0 AS s FROM upd_t", "s",
                      "SUM 逐 case 论证整值：10+20+30=60"));
    v.push(pair!("R3", "SELECT MIN(val) AS lo1, MAX(val) AS hi1 FROM upd_t", "lo1,hi1",
                      "SELECT MIN(val) AS lo, MAX(val) AS hi FROM upd_t", "lo,hi",
                      "别名命名面 × 双聚合（两侧 DF，命名差异不影响值）"));
    // ★ Phase 5 修复锚点（BATCH-6 6-🟠-8）：COUNT(tb) 标准语义 = 忽略 NULL = 3。
    //   修复前 DSQP 空串列名机制输出 2；修复后 Function 投影拒绝 DSQP 交 DF。
    v.push(pair!("R3", "SELECT COUNT(tb) FROM types_t", "COUNT(tb)",
                      "SELECT COUNT(*) FROM types_t WHERE tb IS NOT NULL", "COUNT(*)",
                      "COUNT(BOOL 含 NULL) ≡ COUNT(*) + IS NOT NULL（BATCH-6 锚点）"));
    v.push(pair!("R3", "SELECT COUNT(*) FROM upd_t WHERE grp IN ('a', 'b')", "COUNT(*)",
                      "SELECT COUNT(*) FROM upd_t WHERE grp = 'a' OR grp = 'b'", "COUNT(*)",
                      "IN ↔ OR 展开谓词聚合"));

    // ===== R1 谓词常量化（恒等列 val2 ≡ val）=====
    v.push(pair!("R1", "SELECT id FROM upd_split WHERE val = val2 AND val IS NOT NULL", "id",
                      "SELECT id FROM upd_split WHERE val IS NOT NULL", "id",
                      "恒等列谓词 ↔ 域谓词（行集版）"));
    v.push(pair!("R1", "SELECT id FROM upd_split WHERE val = 20", "id",
                      "SELECT id FROM upd_split WHERE val2 = 20", "id",
                      "常量谓词在恒等列对间可互换"));
    v.push(pair!("R1", "SELECT COUNT(*) FROM upd_split WHERE val = 20", "COUNT(*)",
                      "SELECT COUNT(*) FROM upd_split WHERE val2 = 20 AND val2 IS NOT NULL", "COUNT(*)",
                      "常量计数：恒等列 + 非 NULL 显式化"));
    v.push(pair!("R1", "SELECT id FROM upd_split WHERE val >= 20 AND val = val2 AND val IS NOT NULL", "id",
                      "SELECT id FROM upd_split WHERE val >= 20 AND val IS NOT NULL", "id",
                      "范围 + 恒等 conjunction 常量化消去"));
    v.push(pair!("R1", "SELECT id FROM upd_split WHERE val2 + 0 = 40", "id",
                      "SELECT id FROM upd_split WHERE val = 40", "id",
                      "恒等列表达式侧常量化"));

    // ===== 空集与边界（两形态同空）=====
    v.push(pair!("R1", "SELECT id FROM users WHERE id = 999", "id",
                      "SELECT id FROM users WHERE id = 998", "id",
                      "同空集不同常量（双 0 行）"));
    v.push(pair!("R3", "SELECT COUNT(*) FROM users WHERE age IN (999)", "COUNT(*)",
                      "SELECT COUNT(*) FROM users WHERE age = 999", "COUNT(*)",
                      "空集计数 = 0 双形态"));
    v.push(pair!("R3", "SELECT MIN(age) FROM users WHERE age > 999", "MIN(age)",
                      "SELECT MAX(age) FROM users WHERE age > 999", "MAX(age)",
                      "空集 MIN ≡ 空集 MAX（均 NULL）"));
    v.push(pair!("R2", "SELECT id FROM upd_split WHERE grp = 'nonexist'", "id",
                      "SELECT id + 0 AS i FROM upd_split WHERE grp = 'nonexist'", "i",
                      "VARCHAR 无命中双通道"));
    v.push(pair!("R1", "SELECT id FROM upd_split WHERE val IS NULL", "id",
                      "SELECT id FROM upd_split WHERE val2 IS NULL", "id",
                      "NULL 恒等复制列的 NULL 域互换（三值逻辑：= 对 NULL 不命中，IS NULL 才是 NULL 域）"));

    // ===== Phase 4b：R4 JOIN 等价（INNER JOIN ↔ 逗号等值；两侧均 DF，is_complex_statement 守卫）=====
    v.push(pair!("R4", "SELECT u.name AS n, c.score AS s FROM child_t c JOIN users u ON c.uid = u.id WHERE c.score >= 80", "n,s",
                      "SELECT u.name AS n, c.score AS s FROM child_t c, users u WHERE c.uid = u.id AND c.score >= 80", "n,s",
                      "INNER JOIN ↔ 逗号等值（跨表投影，孤儿/NULL 外键不进内连接）"));
    v.push(pair!("R4", "SELECT COUNT(*) AS c FROM child_t c JOIN users u ON c.uid = u.id", "c",
                      "SELECT COUNT(*) AS c FROM child_t c, users u WHERE c.uid = u.id", "c",
                      "半连接计数：JOIN ↔ 逗号（4 行命中，孤儿 uid=9 与 NULL uid 排除）"));
    v.push(pair!("R4", "SELECT c.id AS cid, u.name AS n FROM child_t c LEFT JOIN users u ON c.uid = u.id", "cid,n",
                      "SELECT c.id AS cid, u.name AS n FROM child_t c LEFT OUTER JOIN users u ON c.uid = u.id", "cid,n",
                      "LEFT JOIN ↔ LEFT OUTER JOIN（OUTER 冗余关键字；孤儿与 NULL 外键行 n=NULL）"));
    v.push(pair!("R4", "SELECT u.id AS uid, c.id AS cid FROM users u JOIN child_t c ON u.id = c.uid AND c.score > 70", "uid,cid",
                      "SELECT u.id AS uid, c.id AS cid FROM users u JOIN child_t c ON u.id = c.uid WHERE c.score > 70", "uid,cid",
                      "INNER JOIN 的 ON 附加条件 ↔ WHERE（仅内连接可交换，3 行命中）"));
    v.push(pair!("R4", "SELECT u.name AS n, COUNT(c.id) AS c FROM users u JOIN child_t c ON u.id = c.uid GROUP BY u.name", "n,c",
                      "SELECT u.name AS n, COUNT(c.id) AS c FROM users u, child_t c WHERE u.id = c.uid GROUP BY u.name", "n,c",
                      "JOIN + GROUP BY 聚合 ↔ 逗号形态（alice 2 / bob 1 / carol 1）"));
    v.push(pair!("R4", "SELECT COUNT(*) AS c FROM hetero_t a JOIN hetero_t b ON a.qty = b.qty2", "c",
                      "SELECT COUNT(*) AS c FROM hetero_t a, hetero_t b WHERE a.qty = b.qty2", "c",
                      "异构表自连接：恒等列对做连接键（qty 域内无重复 → 恰 5）"));
    v.push(pair!("R4", "SELECT h.code AS hc, u.name AS n FROM hetero_t h JOIN users u ON h.qty = u.age", "hc,n",
                      "SELECT h.code AS hc, u.name AS n FROM hetero_t h, users u WHERE h.qty = u.age", "hc,n",
                      "跨域等值连接：异构 BIGINT 域 ∩ users.age（仅 25 命中 carol）"));
    v.push(pair!("R4", "SELECT COUNT(*) AS c FROM hetero_t h JOIN users u ON h.qty > 0 AND u.age > 0", "c",
                      "SELECT COUNT(*) AS c FROM hetero_t h, users u WHERE h.qty > 0 AND u.age > 0", "c",
                      "非等值连接条件 ↔ 逗号 WHERE（笛卡尔过滤形态 2×3=6）"));

    // ===== R5 子查询展开（IN (SELECT) ↔ 半连接/EXISTS/OR；NOT IN 三值逻辑）=====
    v.push(pair!("R5", "SELECT id FROM users WHERE id IN (SELECT uid FROM child_t WHERE score >= 80)", "id",
                      "SELECT u.id AS id FROM users u JOIN (SELECT DISTINCT uid FROM child_t WHERE score >= 80) s ON u.id = s.uid", "id",
                      "IN 子查询 ↔ 派生表半连接（去重语义：uid=1 两行高分只算一次）"));
    v.push(pair!("R5", "SELECT id FROM users WHERE id NOT IN (SELECT uid FROM child_t WHERE score > 1000)", "id",
                      "SELECT id FROM users", "id",
                      "空子查询 NOT IN ≡ 恒真（三值逻辑：NOT IN ∅ = TRUE，全 3 行）"));
    v.push(pair!("R5", "SELECT id FROM users WHERE id NOT IN (SELECT uid FROM child_t)", "id",
                      "SELECT id FROM users WHERE 1 = 0", "id",
                      "含 NULL 子查询的 NOT IN ≡ 恒假（x NOT IN (…,NULL) 永不为 TRUE，双空集）"));
    v.push(pair!("R5", "SELECT id FROM users u WHERE EXISTS (SELECT 1 FROM child_t c WHERE c.uid = u.id)", "id",
                      "SELECT id FROM users u WHERE u.id IN (SELECT uid FROM child_t)", "id",
                      "EXISTS 相关 ↔ IN 半连接（1/2/3）"));
    v.push(pair!("R5", "SELECT id FROM child_t c WHERE EXISTS (SELECT 1 FROM users u WHERE u.id = c.uid)", "id",
                      "SELECT id FROM child_t WHERE uid IN (SELECT id FROM users)", "id",
                      "反向 EXISTS ↔ IN（NULL uid 行不命中，1-4）"));
    v.push(pair!("R5", "SELECT u.id AS id, (SELECT COUNT(*) FROM child_t c WHERE c.uid = u.id) AS c FROM users u", "id,c",
                      "SELECT u.id AS id, COUNT(c.id) AS c FROM users u LEFT JOIN child_t c ON u.id = c.uid GROUP BY u.id", "id,c",
                      "相关标量子查询 ↔ LEFT JOIN + GROUP BY（每用户子行计数 2/1/1）"));
    v.push(pair!("R5", "SELECT COUNT(*) AS c FROM child_t WHERE score > (SELECT MAX(score) FROM child_t WHERE uid = 9)", "c",
                      "SELECT COUNT(*) AS c FROM child_t WHERE score > 55", "c",
                      "标量子查询求值 ↔ 常量折叠（孤儿域 MAX=55，5 行过线）"));
    v.push(pair!("R5", "SELECT code FROM hetero_t WHERE qty IN (SELECT val FROM upd_t)", "code",
                      "SELECT code FROM hetero_t WHERE qty = 10 OR qty = 20 OR qty = 30", "code",
                      "跨表 IN 子查询 ↔ 域常量 OR 展开（upd_t val 域 ∩ qty → k2）"));
    v.push(pair!("R5", "SELECT id FROM users WHERE id IN (SELECT uid FROM child_t WHERE uid IN (SELECT id FROM users WHERE age > 26))", "id",
                      "SELECT id FROM users WHERE id IN (SELECT uid FROM child_t WHERE uid = 1 OR uid = 3)", "id",
                      "嵌套 IN ↔ 单层域常量（age>26 → {1,3}，双层求值 1/3）"));

    // ===== R6 窗口函数 ↔ 关系重写（PARTITION 聚合的经典等价；恒整值）=====
    // 注：投影位标量子查询 DF 55 物理计划未实现（ScalarSubquery 限制），B 侧一律用 JOIN+GROUP BY 形态。
    v.push(pair!("R6", "SELECT id, COUNT(*) OVER (PARTITION BY uid) AS c FROM child_t", "id,c",
                      "SELECT c1.id AS id, s.cnt AS c FROM child_t c1 JOIN (SELECT uid, COUNT(*) AS cnt FROM child_t GROUP BY uid) s ON c1.uid = s.uid OR (c1.uid IS NULL AND s.uid IS NULL)", "id,c",
                      "COUNT OVER 分区 ↔ 分区聚合派生表回连（NULL 分区行：窗口 NULL 同区，等值键需 IS NULL 显式）"));
    v.push(pair!("R6", "SELECT id, SUM(score) OVER (PARTITION BY uid) AS c FROM child_t", "id,c",
                      "SELECT c1.id AS id, s.tot AS c FROM child_t c1 JOIN (SELECT uid, SUM(score) AS tot FROM child_t GROUP BY uid) s ON c1.uid = s.uid OR (c1.uid IS NULL AND s.uid IS NULL)", "id,c",
                      "SUM OVER 分区 ↔ 分区聚合派生表回连（分区和恒整值：177/60/78/55/70）"));
    v.push(pair!("R6", "SELECT id, MAX(score) OVER (PARTITION BY uid) AS c FROM child_t", "id,c",
                      "SELECT c1.id AS id, s.mx AS c FROM child_t c1 JOIN (SELECT uid, MAX(score) AS mx FROM child_t GROUP BY uid) s ON c1.uid = s.uid OR (c1.uid IS NULL AND s.uid IS NULL)", "id,c",
                      "MAX OVER 分区 ↔ 分区聚合派生表回连（uid=1 分区 max=92）"));
    v.push(pair!("R6", "SELECT code, ROW_NUMBER() OVER (ORDER BY qty) AS rn FROM hetero_t", "code,rn",
                      "SELECT h1.code AS code, COUNT(h2.qty) + 1 AS rn FROM hetero_t h1 LEFT JOIN hetero_t h2 ON h2.qty < h1.qty GROUP BY h1.code, h1.qty", "code,rn",
                      "全表序 ROW_NUMBER ↔ 非等值 LEFT JOIN 严格小于计数+1（qty 互异：-5/-3/0/10/25 → 1..5；算术包裹标量子查询 DF 未实现，故用 JOIN 形态）"));
    v.push(pair!("R6", "SELECT id, COUNT(*) OVER () AS c FROM users", "id,c",
                      "SELECT u.id AS id, s.cnt AS c FROM users u JOIN (SELECT COUNT(*) AS cnt FROM users) s ON 1 = 1", "id,c",
                      "空 OVER() 全表分区 ↔ 单行聚合派生表交叉连接（每行 3）"));

    // ===== R7 字符串恒等（UPPER 幂等 / LENGTH / TRIM / CONCAT 单位元；域论证见 note）=====
    v.push(pair!("R7", "SELECT code FROM hetero_t WHERE UPPER(tag) = 'X'", "code",
                      "SELECT code FROM hetero_t WHERE UPPER(UPPER(tag)) = UPPER('x')", "code",
                      "UPPER 幂等（UPPER∘UPPER=UPPER）+ 常量折叠；NULL tag 行两种形态都不命中"));
    v.push(pair!("R7", "SELECT id FROM types_t WHERE LENGTH(ts) = 0", "id",
                      "SELECT id FROM types_t WHERE ts = ''", "id",
                      "LENGTH=0 ↔ 空串等值（空串非 NULL；id=3）"));
    v.push(pair!("R7", "SELECT id FROM types_t WHERE LENGTH(ts) = 5", "id",
                      "SELECT id FROM types_t WHERE ts = 'hello' OR ts = 'world'", "id",
                      "LENGTH=5 ↔ 域内全部 5 字符值 OR 展开（'hello'/'world' 双命中——域论证以数据为准）"));
    v.push(pair!("R7", "SELECT code FROM hetero_t WHERE TRIM(tag) = 'x'", "code",
                      "SELECT code FROM hetero_t WHERE tag = 'x'", "code",
                      "TRIM 无空域恒等（tag 值均无首尾空格，TRIM=幂等）"));
    v.push(pair!("R7", "SELECT code FROM hetero_t WHERE tag IS NOT NULL AND concat(tag, '') = tag", "code",
                      "SELECT code FROM hetero_t WHERE tag IS NOT NULL", "code",
                      "CONCAT 空串右单位元（非 NULL 域上 concat(x,'')=x 恒真，4 行）"));
    v.push(pair!("R7", "SELECT id FROM users WHERE UPPER(name) = 'ALICE'", "id",
                      "SELECT id FROM users WHERE name = 'alice'", "id",
                      "大写比较 ↔ 原值比较（域内 name 全小写，UPPER 可逆）"));
    v.push(pair!("R7", "SELECT id FROM users WHERE LOWER(name) = 'bob'", "id",
                      "SELECT id FROM users WHERE name = 'bob'", "id",
                      "小写幂等（域内 name 已小写，LOWER=恒等）"));
    v.push(pair!("R7", "SELECT id FROM types_t WHERE SUBSTRING(ts, 1, 4) = 'hell'", "id",
                      "SELECT id FROM types_t WHERE ts = 'hello'", "id",
                      "前缀 SUBSTRING ↔ 全值等值（域内仅 hello 以 hell 为前 4 字符）"));

    // ===== R1-R3 异构面复扩（hetero_t：VARCHAR 主键 + 负数/交错 key 域）=====
    v.push(pair!("R1", "SELECT code FROM hetero_t WHERE qty = qty2 AND qty IS NOT NULL", "code",
                      "SELECT code FROM hetero_t WHERE qty IS NOT NULL", "code",
                      "异构恒等列谓词 ↔ 域谓词（qty 域无 NULL，全 5 行）"));
    v.push(pair!("R1", "SELECT code FROM hetero_t WHERE qty = -3", "code",
                      "SELECT code FROM hetero_t WHERE qty2 = -3", "code",
                      "负数常量在恒等列对间互换（k7）"));
    v.push(pair!("R1", "SELECT COUNT(*) AS c FROM hetero_t WHERE qty >= 0", "c",
                      "SELECT COUNT(*) AS c FROM hetero_t WHERE qty2 >= 0 AND qty2 IS NOT NULL", "c",
                      "非负计数：恒等列 + 非 NULL 显式化（含零 0 → 3）"));
    v.push(pair!("R1", "SELECT code FROM hetero_t WHERE qty2 + 0 = 25", "code",
                      "SELECT code FROM hetero_t WHERE qty = 25", "code",
                      "异构恒等列表达式侧常量化（k1）"));
    v.push(pair!("R2", "SELECT code, qty FROM hetero_t WHERE qty < 0", "code,qty",
                      "SELECT code, qty + 0 AS q FROM hetero_t WHERE qty < 0", "code,q",
                      "VARCHAR 主键表负数域双通道（DSQP vs DF）"));
    v.push(pair!("R2", "SELECT code FROM hetero_t WHERE code = 'k4'", "code",
                      "SELECT code || '' AS c FROM hetero_t WHERE code = 'k4'", "c",
                      "VARCHAR 主键点查 vs || 拼接空串（表达式强制 DF）"));
    v.push(pair!("R3", "SELECT code FROM hetero_t WHERE tag IS NULL", "code",
                      "SELECT code FROM hetero_t WHERE NOT (tag IS NOT NULL)", "code",
                      "IS NULL ↔ NOT(IS NOT NULL)（De Morgan；k7）"));
    v.push(pair!("R3", "SELECT code FROM hetero_t WHERE qty IN (-5, 0, 25)", "code",
                      "SELECT code FROM hetero_t WHERE qty = -5 OR qty = 0 OR qty = 25", "code",
                      "含负数与零的三值 IN ↔ OR 展开（k9/k4/k1）"));
    v.push(pair!("R3", "SELECT COUNT(*) AS c FROM hetero_t", "c",
                      "SELECT COUNT(code) AS c FROM hetero_t", "c",
                      "COUNT(*) ≡ COUNT(非空 VARCHAR 主键)（5）"));

    v
}

#[tokio::main]
async fn main() {
    let db = PksDb::open_memory().expect("open_memory");
    let router = pks_db::datafusion::PksSqlRouter::new(Arc::new(db.clone()));

    for s in SETUP {
        exec(&router, s).await;
    }

    let pairs = variants();
    // EMIT_SLT=<dir>：变体对语料落盘模式（plan55 Phase 4a/4b：全绿后
    // 期望值锁定为回归锚点）。期望取当前执行真实输出——本模式仅在基线
    // 全绿时有意义（跑批主路径 mismatch≠0 时拒绝落盘，防把 bug 输出钉成语料）。
    // 分册：Phase 4b 对（R4-R7 或 hetero_t/child_t 面）落 pairs_v2.slt；
    // Phase 4a 原始面（R1-R3 × 原四表）保持 pairs_v1.slt。两册各自携带
    // 完整 SETUP（sweep 每文件独立 DB）。
    let emit_dir = std::env::var("EMIT_SLT").ok();
    let is_4b = |p: &Pair| {
        matches!(p.rule, "R4" | "R5" | "R6" | "R7")
            || p.sql_a.contains("hetero_t")
            || p.sql_a.contains("child_t")
    };
    let mut emit_records: Vec<(bool, String)> = Vec::new();

    let mut mismatches: Vec<(usize, &Pair, Vec<Vec<String>>, Vec<Vec<String>>)> = Vec::new();
    let mut pass = 0usize;
    let mut per_rule: std::collections::BTreeMap<String, (usize, usize)> = Default::default();

    for (i, p) in pairs.iter().enumerate() {
        let rows_a = rows_of(&router, p.cols_a, p.sql_a).await;
        let rows_b = rows_of(&router, p.cols_b, p.sql_b).await;
        let e = per_rule.entry(p.rule.to_string()).or_insert((0, 0));
        if rows_a == rows_b {
            pass += 1;
            e.0 += 1;
            println!("  [{:>2}] PASS {} — {}", i + 1, p.rule, p.note);
            if emit_dir.is_some() {
                // 期望锁定：A 侧行集为 pinned 期望（全绿时 A≡B）。
                // 空行集 = `----` 后零行（SLT 标准空结果形态，不写 "(empty)"）。
                // 类型串按 A 侧渲染值推导（spec §4.4）：裸 `query rowsort` 会被
                // 上游 parser 把 "rowsort" 逐字符消费为 Any 标签、排序模式静默
                // 落空——必须显式写类型串 + rowsort。
                let types = infer_type_str(&rows_a, p.cols_a.split(',').count());
                let mut rec = format!(
                    "# {} — {}\nquery {types} rowsort\n{}\n----\n",
                    p.rule, p.note, p.sql_a.trim()
                );
                for r in &rows_a {
                    rec.push_str(&r.join(" "));
                    rec.push('\n');
                }
                emit_records.push((is_4b(p), rec));
            }
        } else {
            e.1 += 1;
            println!("  [{:>2}] MISMATCH {} — {}", i + 1, p.rule, p.note);
            println!("        A: {}", p.sql_a);
            println!("        B: {}", p.sql_b);
            println!("        A 行集: {:?}", rows_a);
            println!("        B 行集: {:?}", rows_b);
            mismatches.push((i + 1, p, rows_a, rows_b));
        }
    }

    println!("\n== Phase 4a 对拍汇总 ==");
    println!("变体对总数: {} | PASS: {} | MISMATCH: {}", pairs.len(), pass, mismatches.len());
    for (rule, (ok, bad)) in &per_rule {
        println!("  {rule}: pass={ok} mismatch={bad}");
    }
    if let Some(dir) = emit_dir {
        if mismatches.is_empty() {
            std::fs::create_dir_all(&dir).expect("create variant dir");
            let v1: Vec<String> = emit_records
                .iter()
                .filter(|(b, _)| !b)
                .map(|(_, r)| r.clone())
                .collect();
            let v2: Vec<String> = emit_records
                .iter()
                .filter(|(b, _)| *b)
                .map(|(_, r)| r.clone())
                .collect();
            write_volume(
                std::path::Path::new(&dir),
                "pairs_v1.slt",
                "v1 = Phase 4a 原始面（R1-R3 × users/types_t/upd_t/upd_split）",
                &v1,
            );
            write_volume(
                std::path::Path::new(&dir),
                "pairs_v2.slt",
                "v2 = Phase 4b 扩面（R4 JOIN / R5 子查询 / R6 窗口 / R7 字符串 + hetero_t/child_t 异构面）",
                &v2,
            );
        } else {
            panic!("基线非全绿（{} mismatch），拒绝落盘——防把 bug 输出钉成语料", mismatches.len());
        }
    }
    if !mismatches.is_empty() {
        println!("\n⚠️ mismatch = 变体对结果不一致（bug 信号，非期望值失败）——逐条归因");
        println!("   规则×路由路径后登记 BATCH 册（plan55 Phase 4a 验收口径：基线 0 mismatch）");
        std::process::exit(1);
    }
    println!("\n基线达成：0 mismatch——等价变体构造全部被引擎正确覆盖。");
}

/// 单册落盘：完整 SETUP（sweep 每文件独立 DB，语料须自带场景）+ 记录体。
/// 空册跳过（防空文件毒化 sweep 台账）。
fn write_volume(dir: &std::path::Path, file: &str, volume_note: &str, records: &[String]) {
    if records.is_empty() {
        println!("跳过空册: {file}（无对应变体对）");
        return;
    }
    let setup_block = SETUP
        .iter()
        .map(|s| format!("statement ok\n{s}\n\n"))
        .collect::<String>();
    let body = records.iter().map(|r| format!("{r}\n")).collect::<String>();
    let n = records.len();
    let header = format!(
        "# plan55 自动生成变体对语料（CODDTest 规则版）。\n\
         # 生成器：examples/codd_variant_pairs.rs EMIT_SLT 模式\n\
         # 册：{volume_note}（{n} 对）\n\
         # 期望值 = 引擎真实输出（生成时基线全绿）。\n\
         # 记录格式：query <类型串> rowsort（类型串按 A 侧值推导，spec §4.4——裸 rowsort 会被上游消费为标签）\n\
         # 再生成（引擎语义演进后刷新期望）：EMIT_SLT=corpus/pks-native/variant \\\n\
         #   cargo run --example codd_variant_pairs --features sql-full\n\n"
    );
    let path = dir.join(file);
    std::fs::write(&path, format!("{header}{setup_block}{body}"))
        .unwrap_or_else(|e| panic!("落盘失败: {e}"));
    println!("变体语料已落盘: {}（{n} 对）", path.display());
}

async fn exec(router: &pks_db::datafusion::PksSqlRouter, sql: &str) -> Vec<Value> {
    let sql = sql.to_string();
    scope_principal(Some(Principal::super_admin("codd-4a")), async move {
        router.execute_rows(&sql).await
    })
    .await
    .unwrap_or_else(|e| panic!("场景语句执行失败: {e}"))
}

/// 执行变体侧 SQL，按投影列名抽值 → 行元组（字符串渲染）→ 排序（rowsort 语义）。
/// 渲染归一：整值数值统一整数文本（DSQP 出 i64 20 / DF 出 f64 20.0 必须同文），
/// NULL 统一 "NULL"，bool 统一 1/0——两侧通道无关的稳定渲染。
/// DSQP 行模型口径（spec §1.4 同源）：NULL 值的键在 JSON 行里直接缺失——
/// 缺键按 NULL 渲染（slt_corpus_runner render_dsqp_rows 同款处理）。
async fn rows_of(router: &pks_db::datafusion::PksSqlRouter, cols: &str, sql: &str) -> Vec<Vec<String>> {
    let rows = exec(router, sql).await;
    let keys: Vec<&str> = cols.split(',').map(str::trim).collect();
    let mut out: Vec<Vec<String>> = rows
        .iter()
        .map(|r| {
            let obj = r.as_object().expect("行非对象");
            let row_keys = obj.len();
            keys.iter()
                .map(|k| match r.get(k) {
                    Some(v) => render_val(Some(v)),
                    None => {
                        if row_keys < keys.len() {
                            // DSQP NULL 缺键口径（spec §1.4 同源）：行键数少于投影列数
                            // = 该键的值为 NULL 被 DSQP 行模型丢弃 → 渲染 NULL
                            "NULL".to_string()
                        } else if row_keys == keys.len() && keys.len() == 1 {
                            // DF 通道无别名聚合的输出列名是表达式形态（MIN(users.age)），
                            // 与书写名（MIN(age)）不一致——单列结果按唯一值取
                            render_val(obj.values().next())
                        } else {
                            panic!(
                                "投影列 {k} miss 且行含 {row_keys} 键（{obj:?}）——生成器列名书写错误"
                            );
                        }
                    }
                })
                .collect()
        })
        .collect();
    out.sort();
    out
}

/// 按 A 侧真实输出推导 SLT 类型串（spec §4.4 记录格式纪律）：
/// 逐列看渲染值——"NULL" 跟随该列首个非 NULL 值；纯整数 → I，其余（含
/// 浮点/字符串）→ R/T 由 render_val 产物区分不了时统一 T（本生成器
/// 整值约束过滤器保证无浮点断言，字符串值标 T，整数标 I）。
fn infer_type_str(rows: &[Vec<String>], ncols: usize) -> String {
    let mut types = vec!["T"; ncols];
    for (ci, t) in types.iter_mut().enumerate() {
        for r in rows {
            let v = r.get(ci).map(String::as_str).unwrap_or("NULL");
            if v != "NULL" {
                *t = if v.parse::<i64>().is_ok() { "I" } else { "T" };
                break;
            }
        }
    }
    types.concat()
}

fn render_val(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "NULL".to_string(),
        Some(Value::Bool(b)) => if *b { "1" } else { "0" }.to_string(),
        Some(Value::Number(n)) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(f) = n.as_f64() {
                // 整值浮点归一（20.0 → "20"）：通道漂移（i64 vs f64）不下假阳性；
                // 非整值浮点本生成器禁用（整值约束过滤器），出现即渲染原样暴露
                if f.fract() == 0.0 && f.abs() < 9e15 {
                    format!("{}", f as i64)
                } else {
                    n.to_string()
                }
            } else {
                n.to_string()
            }
        }
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}
