//! 定时恢复演练（plan41 S3）——backup → restore → 行数/指纹对账
//!
//! 与 backup_tests.rs 的区别：那是单元级验证（字段/往返），本文件是**演练级**——
//! 模拟夜间值班脚本每夜一次的完整灾难恢复流程：
//! 1. 源库建 3 表（带 PK，避开无 PK 表 restore 丢行的 pre-existing 缺陷）+ 批量写入
//! 2. 逐表计算行数指纹（排序后 SUM(hash) 口径，与行数双对账）
//! 3. Backup（两跳确认）到临时文件
//! 4. 全新实例 Restore（两跳确认）
//! 5. 恢复后逐表行数 + 指纹对账，任何不一致 = 恢复链数据丢失
//!
//! 运行：cargo test --test restore_drill_tests -- --test-threads=2
//! 夜巡：nightly_watch.ps1 Run-Guarded "restore_drill"（替换旧 bash 版假接线）

use pks_db::auth::Principal;
use pks_db::auth::principal_context::scope_with_auth_sync;
use pks_db::entity::{EntityDef, FieldDef, FieldType};
use pks_db::protocol::{DsqpOperation, DsqpRequest, RequestMeta};
use pks_db::PksDb;
use serde_json::json;

fn exec_admin<R>(f: impl FnOnce() -> R) -> R {
    scope_with_auth_sync(Some(Principal::super_admin("restore-drill")), None, f)
}

/// F 盘临时目录优先（铁律：禁止 C 盘临时文件）。
fn setup_tmp() -> tempfile::TempDir {
    let base = "F:/datachain/pks-db/target-amh/tmp";
    let base = if std::fs::create_dir_all(base).is_ok() {
        base.to_string()
    } else {
        std::env::var("TEMP").unwrap_or_else(|_| "/tmp".to_string())
    };
    tempfile::Builder::new()
        .prefix("restore-drill-")
        .tempdir_in(&base)
        .expect("创建临时目录失败")
}

/// backup_path 只接受相对路径（PROTO-002），把绝对路径转为相对 CWD。
fn rel_path(tmp: &tempfile::TempDir, file: &str) -> String {
    let abs = tmp.path().join(file);
    let cwd = std::env::current_dir().expect("获取 CWD 失败");
    abs.strip_prefix(&cwd)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| file.to_string())
}

fn confirmed_backup_req(db: &PksDb, path: &str) -> DsqpRequest {
    let first = DsqpRequest {
        operation: DsqpOperation::Backup,
        backup_path: Some(path.to_string()),
        meta: Some(RequestMeta {
            why: Some("nightly_restore_drill".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let pending = exec_admin(|| db.execute(&first)).expect("backup 首发应返回 pending");
    let token = pending
        .confirm_token
        .clone()
        .expect("pending 响应必须携带 confirm_token");
    DsqpRequest {
        operation: DsqpOperation::Backup,
        backup_path: Some(path.to_string()),
        meta: Some(RequestMeta {
            why: Some("nightly_restore_drill".into()),
            confirm_token: Some(token),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn confirmed_restore_req(db: &PksDb, path: &str) -> DsqpRequest {
    let first = DsqpRequest {
        operation: DsqpOperation::Restore,
        backup_path: Some(path.to_string()),
        meta: Some(RequestMeta {
            why: Some("nightly_restore_drill".into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let pending = exec_admin(|| db.execute(&first)).expect("restore 首发应返回 pending");
    let token = pending
        .confirm_token
        .clone()
        .expect("pending 响应必须携带 confirm_token");
    DsqpRequest {
        operation: DsqpOperation::Restore,
        backup_path: Some(path.to_string()),
        meta: Some(RequestMeta {
            why: Some("nightly_restore_drill".into()),
            confirm_token: Some(token),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// 演练用表：全部带 PK（无 PK 表 restore 丢行是已登记 pre-existing 缺陷，
/// 演练目标是验证恢复链本身，不在演练里踩已知坑）。
fn drill_entity(table: &str, extra: &[(&str, FieldType)]) -> EntityDef {
    EntityDef {
        table_name: table.to_string(),
        cluster_by: None,
        fields: {
            let mut v = vec![FieldDef {
                name: "id".to_string(),
                field_type: FieldType::I64,
                primary_key: true,
                ..Default::default()
            }];
            v.extend(extra.iter().map(|(n, t)| FieldDef {
                name: n.to_string(),
                field_type: t.clone(),
                primary_key: false,
                ..Default::default()
            }));
            v
        },
        ..Default::default()
    }
}

/// 表行数 + 值指纹：行序列化后排序，逐行 FNV-1a 哈希累加。
/// 行数相同但值不同（如恢复成脏数据）时指纹必然不同。
fn table_fingerprint(db: &PksDb, table: &str) -> (usize, u64) {
    let resp = exec_admin(|| {
        db.execute(&DsqpRequest {
            operation: DsqpOperation::Select,
            table: table.to_string(),
            ..Default::default()
        })
    })
    .unwrap_or_else(|e| panic!("select {table} 失败: {e:?}"));
    let mut rows: Vec<String> = resp
        .data
        .iter()
        .map(|r| {
            // BTreeMap 按 key 排序，消除字段序不确定性
            let sorted: std::collections::BTreeMap<&String, &serde_json::Value> = r.iter().collect();
            serde_json::to_string(&sorted).expect("行序列化")
        })
        .collect();
    rows.sort();
    let mut hash: u64 = 0xcbf29ce484222325;
    for row in &rows {
        for b in row.as_bytes() {
            hash ^= *b as u64;
            hash = hash.wrapping_mul(0x100000001b3);
        }
    }
    (rows.len(), hash)
}

/// 完整演练：三表（数值/字符串/混合）写入 → backup → 新实例 restore → 对账。
#[test]
fn drill_backup_restore_fingerprint_reconciles() {
    let tmp = setup_tmp();
    let path = rel_path(&tmp, "drill.pksb");

    // ── 1. 源库：建表 + 批量写入 ──
    let src = PksDb::open_memory().expect("open 源库");
    exec_admin(|| {
        src.create_table(drill_entity("drill_orders", &[("amount", FieldType::F64)])).expect("建表 orders");
        src.create_table(drill_entity("drill_users", &[("name", FieldType::String)])).expect("建表 users");
        src.create_table(drill_entity(
            "drill_mix",
            &[("label", FieldType::String), ("score", FieldType::F64)],
        ))
        .expect("建表 mix");
    });
    exec_admin(|| {
        for i in 0..200i64 {
            src.execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "drill_orders".into(),
                data: json!({"id": i, "amount": (i as f64) * 1.5}),
                ..Default::default()
            })
            .expect("insert orders");
        }
        for i in 0..100i64 {
            src.execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "drill_users".into(),
                data: json!({"id": i, "name": format!("user-{i:04}")}),
                ..Default::default()
            })
            .expect("insert users");
        }
        for i in 0..50i64 {
            src.execute(&DsqpRequest {
                operation: DsqpOperation::Insert,
                table: "drill_mix".into(),
                data: json!({"id": i, "label": format!("mix-{i}"), "score": -1.0 * (i as f64)}),
                ..Default::default()
            })
            .expect("insert mix");
        }
    });

    // ── 2. 源库指纹（行数, hash）──
    let src_fp: Vec<(&str, usize, u64)> = ["drill_orders", "drill_users", "drill_mix"]
        .iter()
        .map(|t| {
            let (n, h) = table_fingerprint(&src, t);
            (*t, n, h)
        })
        .collect();

    // ── 3. Backup（两跳确认）──
    let backup_resp = exec_admin(|| src.execute(&confirmed_backup_req(&src, &path)));
    assert!(backup_resp.is_ok(), "backup 应成功: {:?}", backup_resp.err());

    // ── 4. 新实例 Restore（两跳确认）──
    let dst = PksDb::open_memory().expect("open 目标库");
    let restore_resp = exec_admin(|| dst.execute(&confirmed_restore_req(&dst, &path)));
    assert!(restore_resp.is_ok(), "restore 应成功: {:?}", restore_resp.err());

    // ── 5. 对账：逐表行数 + 指纹 ──
    for (table, src_rows, src_hash) in &src_fp {
        let (dst_rows, dst_hash) = table_fingerprint(&dst, table);
        assert_eq!(
            dst_rows, *src_rows,
            "{table} 行数对账失败：源 {src_rows} vs 恢复后 {dst_rows}（恢复链丢行/多行）"
        );
        assert_eq!(
            dst_hash, *src_hash,
            "{table} 指纹对账失败：源 {src_hash:#x} vs 恢复后 {dst_hash:#x}（行数同但值不同=脏恢复）"
        );
    }
}

/// 演练退化场景：源库空表（仅 schema）也必须完整恢复——空表丢失 = schema 漂移。
#[test]
fn drill_empty_table_schema_survives_restore() {
    let tmp = setup_tmp();
    let path = rel_path(&tmp, "drill-empty.pksb");

    let src = PksDb::open_memory().expect("open 源库");
    exec_admin(|| {
        src.create_table(drill_entity("drill_empty", &[("v", FieldType::I64)])).expect("建表");
    });
    let (rows, _) = table_fingerprint(&src, "drill_empty");
    assert_eq!(rows, 0, "前置：源表应为空");

    let backup_resp = exec_admin(|| src.execute(&confirmed_backup_req(&src, &path)));
    assert!(backup_resp.is_ok(), "backup 应成功: {:?}", backup_resp.err());

    let dst = PksDb::open_memory().expect("open 目标库");
    let restore_resp = exec_admin(|| dst.execute(&confirmed_restore_req(&dst, &path)));
    assert!(restore_resp.is_ok(), "restore 应成功: {:?}", restore_resp.err());

    // 空表恢复后 Select 不应报 table not found
    let (dst_rows, _) = table_fingerprint(&dst, "drill_empty");
    assert_eq!(dst_rows, 0, "空表恢复后应为 0 行且表可查（schema 未恢复会直接 panic 于 select）");
}

/// 演练复盘场景：backup 文件被外部篡改（单字节翻转）→ restore 必须失败而非静默恢复脏数据。
/// （SM3 完整性链的演练级验证——如果 restore 不校验，篡改文件会变成"成功恢复"假象。）
#[test]
fn drill_tampered_backup_file_must_fail_restore() {
    let tmp = setup_tmp();
    let path = rel_path(&tmp, "drill-tamper.pksb");

    let src = PksDb::open_memory().expect("open 源库");
    exec_admin(|| {
        src.create_table(drill_entity("drill_t", &[("v", FieldType::I64)])).expect("建表");
        src.execute(&DsqpRequest {
            operation: DsqpOperation::Insert,
            table: "drill_t".into(),
            data: json!({"id": 1, "v": 42}),
            ..Default::default()
        })
        .expect("insert");
    });
    let backup_resp = exec_admin(|| src.execute(&confirmed_backup_req(&src, &path)));
    assert!(backup_resp.is_ok(), "backup 应成功: {:?}", backup_resp.err());

    // 篡改：文件中段单字节翻转（避开文件头魔数，让完整性校验而非格式识别来拦）
    let abs = tmp.path().join("drill-tamper.pksb");
    let mut bytes = std::fs::read(&abs).expect("读 backup 文件");
    assert!(bytes.len() > 64, "backup 文件应有实质内容");
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xff;
    std::fs::write(&abs, &bytes).expect("写回篡改文件");

    let dst = PksDb::open_memory().expect("open 目标库");
    let restore_result = exec_admin(|| dst.execute(&confirmed_restore_req(&dst, &path)));
    // 两跳确认的第二跳是确认后的真执行——篡改文件应导致 Err 或失败响应
    let failed = match &restore_result {
        Err(_) => true,
        Ok(resp) => resp.status != "success",
    };
    assert!(
        failed,
        "篡改的 backup 文件必须被拒绝（Err 或非 success），实际: {:?}",
        restore_result.as_ref().map(|r| &r.status)
    );
}
