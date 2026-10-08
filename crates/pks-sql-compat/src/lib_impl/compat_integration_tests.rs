//! plugin（pgwire/MCP）路径「UPSERT 复杂形态」(#77) 与「约束 enforcement」(#78)
//! 端到端集成测试。
//!
//! 经由 [`SqlCompatPlugin`] 真实执行 SQL，验证从 **解析 → 翻译 → 引擎执行** 的全链路语义：
//! - #77：REPLACE INTO / INSERT OR REPLACE / INSERT OR IGNORE / ON DUPLICATE KEY UPDATE /
//!        ON CONFLICT DO NOTHING / ON CONFLICT DO UPDATE SET col = excluded.col；
//! - #78：CREATE TABLE 内联 UNIQUE / CHECK / FOREIGN KEY 在写路径被真实强制（fail-closed）。
//!
//! 这些测试是对引擎层既有单测（insert_deep_tests / referential.rs）的 **SQL 接口层佐证**——
//! 引擎层已证明逻辑正确，这里证明同一语义在用户可见的 SQL 入口同样生效。

#[cfg(all(test, feature = "datafusion-integration"))]
mod compat_integration_tests {
    use crate::engine::PksDbBuilder;
    use crate::SqlCompatPlugin;
    use crate::SqlResponse;
    use pks_auth::principal_context::scope_with_auth_sync;
    use pks_auth::Principal;
    use serde_json::Value;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn plugin() -> SqlCompatPlugin {
        let db = PksDbBuilder::memory()
            .build()
            .expect("build in-memory db for compat integration test");
        SqlCompatPlugin::new(Arc::new(db))
    }

    /// 真实执行一条 SQL，返回完整 `SqlResponse`（不断言成功/失败）。
    fn run(p: &SqlCompatPlugin, sql: &str) -> SqlResponse {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        scope_with_auth_sync(Some(Principal::super_admin("compat-test")), None, || {
            rt.block_on(p.execute(sql))
        })
    }

    /// 执行并断言成功；失败给出 SQL 与错误信息。
    fn run_ok(p: &SqlCompatPlugin, sql: &str) {
        let r = run(p, sql);
        assert!(
            r.success,
            "expected success for SQL: {sql}\n  error: {:?}",
            r.message
        );
    }

    /// 执行并断言失败，且错误信息包含 `needle`（用于校验"诚实报错"而非静默吞）。
    fn run_err(p: &SqlCompatPlugin, sql: &str, needle: &str) {
        let r = run(p, sql);
        assert!(!r.success, "expected failure for SQL: {sql}");
        let msg = r.message.as_deref().unwrap_or("");
        assert!(
            msg.contains(needle),
            "error for `{sql}` should mention `{needle}`, got: {msg:?}"
        );
    }

    /// 把 SELECT 结果收成 `kcol -> vcol` 整数映射（列名大小写不敏感）。
    fn collect_kv(p: &SqlCompatPlugin, sql: &str, kcol: &str, vcol: &str) -> HashMap<i64, i64> {
        let r = run(p, sql);
        assert!(r.success, "select failed: {sql}\n  {:?}", r.message);
        let mut map = HashMap::new();
        for row in &r.rows {
            if let Value::Object(o) = row {
                let k = o
                    .iter()
                    .find(|(k, _)| k.to_ascii_lowercase() == kcol.to_ascii_lowercase())
                    .and_then(|(_, v)| v.as_i64());
                let v = o
                    .iter()
                    .find(|(k, _)| k.to_ascii_lowercase() == vcol.to_ascii_lowercase())
                    .and_then(|(_, v)| v.as_i64());
                if let (Some(k), Some(v)) = (k, v) {
                    map.insert(k, v);
                }
            }
        }
        map
    }

    fn count(p: &SqlCompatPlugin, table: &str) -> usize {
        let r = run(p, &format!("SELECT * FROM {table}"));
        assert!(r.success, "count select failed for {table}");
        r.rows.len()
    }

    // ============================ #77 UPSERT 复杂形态 ============================

    #[test]
    fn upsert_replace_into() {
        let p = plugin();
        run_ok(&p, "CREATE TABLE u (id INT PRIMARY KEY, v INT)");
        run_ok(&p, "INSERT INTO u (id, v) VALUES (1, 10)");
        // REPLACE 既有 PK=1 → 删除旧行 + 插入新行（仍单行）
        run_ok(&p, "REPLACE INTO u (id, v) VALUES (1, 20)");
        assert_eq!(count(&p, "u"), 1, "REPLACE should keep a single row");
        assert_eq!(collect_kv(&p, "SELECT * FROM u", "id", "v").get(&1), Some(&20));
        // REPLACE 不存在的 PK=2 → 等价 INSERT
        run_ok(&p, "REPLACE INTO u (id, v) VALUES (2, 30)");
        assert_eq!(count(&p, "u"), 2);
        assert_eq!(collect_kv(&p, "SELECT * FROM u", "id", "v").get(&2), Some(&30));
    }

    #[test]
    fn upsert_insert_or_replace() {
        let p = plugin();
        run_ok(&p, "CREATE TABLE u (id INT PRIMARY KEY, v INT)");
        run_ok(&p, "INSERT INTO u (id, v) VALUES (1, 10)");
        run_ok(&p, "INSERT OR REPLACE INTO u (id, v) VALUES (1, 99)");
        assert_eq!(count(&p, "u"), 1, "INSERT OR REPLACE must not add a row on PK conflict");
        assert_eq!(collect_kv(&p, "SELECT * FROM u", "id", "v").get(&1), Some(&99));
    }

    #[test]
    fn upsert_insert_or_ignore() {
        let p = plugin();
        run_ok(&p, "CREATE TABLE u (id INT PRIMARY KEY, v INT)");
        run_ok(&p, "INSERT INTO u (id, v) VALUES (1, 10)");
        // PK 冲突 → IGNORE：保持原行不变、不新增行
        run_ok(&p, "INSERT OR IGNORE INTO u (id, v) VALUES (1, 999)");
        assert_eq!(count(&p, "u"), 1, "INSERT OR IGNORE must not add a row on PK conflict");
        assert_eq!(
            collect_kv(&p, "SELECT * FROM u", "id", "v").get(&1),
            Some(&10),
            "original row must be untouched"
        );
        // 不同 PK → 正常插入
        run_ok(&p, "INSERT OR IGNORE INTO u (id, v) VALUES (2, 20)");
        assert_eq!(count(&p, "u"), 2);
    }

    #[test]
    fn upsert_on_duplicate_key_update() {
        let p = plugin();
        run_ok(&p, "CREATE TABLE u (id INT PRIMARY KEY, v INT)");
        run_ok(&p, "INSERT INTO u (id, v) VALUES (1, 10)");
        run_ok(
            &p,
            "INSERT INTO u (id, v) VALUES (1, 20) ON DUPLICATE KEY UPDATE v = 20",
        );
        assert_eq!(count(&p, "u"), 1, "ON DUPLICATE KEY UPDATE must not add a row");
        assert_eq!(
            collect_kv(&p, "SELECT * FROM u", "id", "v").get(&1),
            Some(&20),
            "conflicting row must be updated"
        );
    }

    #[test]
    fn upsert_on_conflict_do_nothing() {
        let p = plugin();
        run_ok(&p, "CREATE TABLE u (id INT PRIMARY KEY, v INT)");
        run_ok(&p, "INSERT INTO u (id, v) VALUES (1, 10)");
        run_ok(&p, "INSERT INTO u (id, v) VALUES (1, 999) ON CONFLICT DO NOTHING");
        assert_eq!(count(&p, "u"), 1, "ON CONFLICT DO NOTHING must not add a row");
        assert_eq!(collect_kv(&p, "SELECT * FROM u", "id", "v").get(&1), Some(&10));
    }

    #[test]
    fn upsert_on_conflict_do_update_excluded() {
        let p = plugin();
        run_ok(&p, "CREATE TABLE u (id INT PRIMARY KEY, v INT)");
        run_ok(&p, "INSERT INTO u (id, v) VALUES (1, 10)");
        run_ok(
            &p,
            "INSERT INTO u (id, v) VALUES (1, 20) ON CONFLICT (id) DO UPDATE SET v = excluded.v",
        );
        assert_eq!(count(&p, "u"), 1);
        assert_eq!(collect_kv(&p, "SELECT * FROM u", "id", "v").get(&1), Some(&20));

        // 多列 + 多赋值：excluded.<col> 对位输入行各列
        run_ok(&p, "CREATE TABLE w (id INT PRIMARY KEY, a INT, b INT)");
        run_ok(&p, "INSERT INTO w (id, a, b) VALUES (1, 1, 1)");
        run_ok(
            &p,
            "INSERT INTO w (id, a, b) VALUES (1, 7, 9) ON CONFLICT (id) DO UPDATE SET a = excluded.a, b = excluded.b",
        );
        assert_eq!(collect_kv(&p, "SELECT * FROM w", "id", "a").get(&1), Some(&7));
        assert_eq!(collect_kv(&p, "SELECT * FROM w", "id", "b").get(&1), Some(&9));
    }

    // ====================== #78 约束 enforcement（写路径真实强制） ======================

    #[test]
    fn constraint_unique_enforced() {
        let p = plugin();
        run_ok(&p, "CREATE TABLE u (id INT PRIMARY KEY, code INT UNIQUE)");
        run_ok(&p, "INSERT INTO u (id, code) VALUES (1, 100)");
        // 重复 code=100 必须被拒（fail-closed，绝不静默吞）
        run_err(&p, "INSERT INTO u (id, code) VALUES (2, 100)", "UNIQUE");
        assert_eq!(count(&p, "u"), 1, "duplicate UNIQUE must not be inserted");
    }

    #[test]
    fn constraint_check_enforced() {
        let p = plugin();
        run_ok(&p, "CREATE TABLE u (id INT PRIMARY KEY, age INT CHECK (age >= 0))");
        run_ok(&p, "INSERT INTO u (id, age) VALUES (1, 5)");
        // age=-3 违反 CHECK 必须被拒
        run_err(&p, "INSERT INTO u (id, age) VALUES (2, -3)", "CHECK");
        assert_eq!(count(&p, "u"), 1, "CHECK-violating row must not be inserted");
    }

    #[test]
    fn constraint_foreign_key_enforced() {
        let p = plugin();
        run_ok(&p, "CREATE TABLE p (id INT PRIMARY KEY, name INT)");
        run_ok(
            &p,
            "CREATE TABLE c (id INT PRIMARY KEY, pid INT, FOREIGN KEY (pid) REFERENCES p(id))",
        );
        run_ok(&p, "INSERT INTO p (id, name) VALUES (1, 10)");
        // 引用存在的父行 → 允许
        run_ok(&p, "INSERT INTO c (id, pid) VALUES (1, 1)");
        // 引用不存在的父行 → 拒绝
        run_err(&p, "INSERT INTO c (id, pid) VALUES (2, 999)", "FOREIGN KEY");
        assert_eq!(count(&p, "c"), 1, "FK-violating child row must not be inserted");
    }

    // ─────────────────────────────────────────────────────────────────────────
    // G-03 plugin 多语句批处理（分号分隔、顺序执行、失败即停）
    // ─────────────────────────────────────────────────────────────────────────
    #[test]
    fn g03_multi_statement_batch_executes_all() {
        let p = plugin();
        let r = run(
            &p,
            "CREATE TABLE bt (id INT PRIMARY KEY, v INT); INSERT INTO bt VALUES (1, 10), (2, 20); SELECT * FROM bt",
        );
        let batch = r
            .batch
            .as_ref()
            .expect("multi-statement should return a batch response");
        assert_eq!(batch.len(), 3, "expect 3 per-statement results");
        assert!(
            batch.iter().all(|b| b.success),
            "all three statements should succeed"
        );
        assert!(r.success, "overall batch should report success");
        // 第三条 SELECT 应返回 2 行
        assert_eq!(batch[2].rows.len(), 2, "SELECT should return 2 rows");
    }

    #[test]
    fn g03_multi_statement_batch_stops_on_failure() {
        let p = plugin();
        // 第 1 条建表+插入成功；第 2 条主键冲突失败；第 3 条不应执行（失败即停）
        let r = run(
            &p,
            "CREATE TABLE bt2 (id INT PRIMARY KEY, v INT); INSERT INTO bt2 VALUES (1, 1), (1, 1); SELECT * FROM bt2",
        );
        assert!(!r.success, "batch with a failing statement must report failure");
        let batch = r
            .batch
            .as_ref()
            .expect("multi-statement should return a batch response");
        assert_eq!(batch.len(), 2, "should stop after the failing 2nd statement");
        assert!(batch[0].success, "first statement should have succeeded");
        assert!(!batch[1].success, "second (pk-duplicate) statement should have failed");
    }

    // ─────────────────────────────────────────────────────────────────────────
    // G-05 plugin 路径 ALTER TABLE ADD/DROP CONSTRAINT（对齐 router 同源实现）
    // ─────────────────────────────────────────────────────────────────────────
    #[test]
    fn g05_alter_add_unique_and_drop_constraint() {
        let p = plugin();
        run_ok(&p, "CREATE TABLE ut (id INT PRIMARY KEY, v INT)");
        run_ok(&p, "INSERT INTO ut VALUES (1, 10)");
        run_ok(&p, "INSERT INTO ut VALUES (2, 20)");
        // ADD NAMED UNIQUE
        run_ok(&p, "ALTER TABLE ut ADD CONSTRAINT uq_v UNIQUE (v)");
        // 重复 v=10 的写入应被拒
        run_err(&p, "INSERT INTO ut VALUES (3, 10)", "UNIQUE");
        assert_eq!(count(&p, "ut"), 2, "duplicate-v insert must be rejected");
        // DROP CONSTRAINT 后放行
        run_ok(&p, "ALTER TABLE ut DROP CONSTRAINT uq_v");
        run_ok(&p, "INSERT INTO ut VALUES (3, 10)");
        assert_eq!(count(&p, "ut"), 3, "after drop, duplicate-v insert allowed");
    }

    // ─────────────────────────────────────────────────────────────────────────
    // G-02 plugin 路径 ALTER COLUMN TYPE：同型重述 no-op；真实变更诚实拒绝
    // ─────────────────────────────────────────────────────────────────────────
    #[test]
    fn g02_alter_column_type_honest_subset() {
        let p = plugin();
        run_ok(&p, "CREATE TABLE at_t (id INT PRIMARY KEY, c INT)");
        run_ok(&p, "INSERT INTO at_t (id, c) VALUES (1, 42)");
        // 同型重述（INT → INT）：no-op 成功，数据不变
        run_ok(&p, "ALTER TABLE at_t ALTER COLUMN c TYPE INT");
        let r = run(&p, "SELECT * FROM at_t");
        assert!(r.success, "select failed: {:?}", r.message);
        let c = r.rows.iter().find_map(|row| {
            row.as_object()
                .and_then(|o| o.iter().find(|(k, _)| k.eq_ignore_ascii_case("c")).map(|(_, v)| v.clone()))
        });
        assert_eq!(c.as_ref().and_then(|v| v.as_i64()), Some(42), "got {c:?}");
        // plan60 G-02 storage 钩子落地（plan61 §六.2，2026-10-08）：数值族
        // widening 真重编码成功（原诚实拒绝语义已升级）。
        run_ok(&p, "ALTER TABLE at_t ALTER COLUMN c TYPE DOUBLE PRECISION");
        let r = run(&p, "SELECT c FROM at_t");
        assert!(r.success, "select after widening failed: {:?}", r.message);
        assert_eq!(
            r.rows[0]["c"].as_f64(),
            Some(42.0),
            "widening 后值应为 42.0（物理重编码）：{:?}",
            r.rows[0]["c"]
        );
        // USINGS 跨族授权路径仍工作（TEXT USING c::text）
        run_ok(&p, "ALTER TABLE at_t ALTER COLUMN c TYPE TEXT USING c::text");
        let r = run(&p, "SELECT c FROM at_t");
        assert!(r.success, "select after cross-family failed: {:?}", r.message);
        assert_eq!(
            r.rows[0]["c"].as_str(),
            Some("42.0"),
            "跨族 USING 后串化：{:?}",
            r.rows[0]["c"]
        );
    }

    // ═══ 复合主键诚实拒绝（2026-10-09，架构缺口清偿）═══
    // 物理 key 是单 i64（Row.key / bitcask 热区键 / pax 行身份），复合 PK
    // 无法无损承载。旧实现静默建成"只认第一个 PK 字段"，第二字段判重
    // 失效（可重复可 NULL）——错误数据比拒绝更贵，CREATE 面明示拒绝。

    #[test]
    fn composite_pk_table_level_rejected() {
        let p = plugin();
        run_err(
            &p,
            "CREATE TABLE cp1 (a INT, b INT, v INT, PRIMARY KEY (a, b))",
            "composite PRIMARY KEY",
        );
        run_err(
            &p,
            "CREATE TABLE cp1 (a INT, b INT, v INT, PRIMARY KEY (a, b))",
            "surrogate single-column",
        );
    }

    #[test]
    fn composite_pk_column_level_multi_flag_rejected() {
        let p = plugin();
        // 两列各自标 PRIMARY KEY 与表级复合 PK 等价——同样拒绝
        run_err(
            &p,
            "CREATE TABLE cp2 (a INT PRIMARY KEY, b INT PRIMARY KEY, v INT)",
            "composite PRIMARY KEY",
        );
        // 单列 PK 照常建表（不误伤）
        run_ok(&p, "CREATE TABLE cp3 (a INT PRIMARY KEY, b INT, v INT)");
    }
}
