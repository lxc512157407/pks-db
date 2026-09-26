use super::*;
/// 物化表分片池（身份键与树缓存共用 TreeIdent；表本体 Arc<Mutex<PaxTable>>
/// ——PaxTable 写方法是 &mut self，scan_columns_pruned 是 &self，但借 park
/// Mutex 统一收口最简；读路径持锁时长 = 列拷贝，µs 级）
pub(crate) static PAX_ZSET_TABLES: std::sync::LazyLock<
    [parking_lot::RwLock<HashMap<TreeIdent, std::sync::Arc<parking_lot::Mutex<pks_storage::pax_backend::PaxTable>>>>; TREE_SHARD_COUNT],
> = std::sync::LazyLock::new(|| {
    std::array::from_fn(|_| parking_lot::RwLock::new(HashMap::new()))
});

/// 物化表列名（seq 主键 / score / member）
pub(crate) const PAX_COL_SEQ: &str = "seq";
pub(crate) const PAX_COL_SCORE: &str = "score";
pub(crate) const PAX_COL_MEMBER: &str = "member";

/// 建新表壳（不灌数据）
pub(crate) fn pax_zset_table_new(engine_ptr: usize, ns: &str, key: &[u8]) -> pks_storage::pax_backend::PaxTable {
    use pks_common::entity::entity_def::EntityDef;
    use pks_common::entity::field::{FieldDef, FieldType};
    // 表名：内部前缀 + 引擎指针 + ns + user_key 十六进制——pax 表不落
    // 引擎键空间（KEV/SCAN/DBSIZE 无泄漏面），前缀与 SQL 表空间隔离
    let mut name = format!("__resp_zset__{engine_ptr:x}__{ns}__");
    for b in key {
        name.push_str(&format!("{b:02x}"));
    }
    let entity = EntityDef {
        table_name: name,
        fields: vec![
            FieldDef { name: PAX_COL_SEQ.into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: PAX_COL_SCORE.into(), field_type: FieldType::F64, ..Default::default() },
            FieldDef { name: PAX_COL_MEMBER.into(), field_type: FieldType::String, ..Default::default() },
        ],
        ..Default::default()
    };
    pks_storage::pax_backend::PaxTable::new(&entity)
}

/// 取/建物化表条目（建壳；灌数据在 refresh）
pub(crate) fn pax_zset_entry(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
) -> std::sync::Arc<parking_lot::Mutex<pks_storage::pax_backend::PaxTable>> {
    let idx = tree_shard_index(ns, key);
    let ident = tree_ident(engine, ns, key);
    let mut shard = PAX_ZSET_TABLES[idx].write();
    shard
        .entry(ident)
        .or_insert_with(|| {
            std::sync::Arc::new(parking_lot::Mutex::new(pax_zset_table_new(
                engine as *const _ as usize,
                ns,
                key,
            )))
        })
        .clone()
}

/// 只读探测：表存在才返回（冷路径查询不建空壳）
pub(crate) fn pax_zset_entry_readonly(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
) -> Option<std::sync::Arc<parking_lot::Mutex<pks_storage::pax_backend::PaxTable>>> {
    let idx = tree_shard_index(ns, key);
    PAX_ZSET_TABLES[idx]
        .read()
        .get(&tree_ident(engine, ns, key))
        .cloned()
}

/// 全量刷新物化表（完整快照重建）：换新壳 → 按 score 有序逐行 insert。
/// 调用时机 = 整写收敛（zset_store）与建树侧（get_or_build 新建时）——
/// 两处都持同键分片锁，pax 写串行；O(N) 只在收敛点付。
pub(crate) fn pax_zset_refresh(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
    items: &[(f64, Vec<u8>)],
) {
    // L2.5 门控（性能回归自纠）：无落盘目录（ephemeral 默认）时 pax 内存表
    // 是死重——"树失 pax 在"的状态在 ephemeral 下不可达（invalidate 连带删），
    // 全量重建纯属白付（每次整写 O(N)）。落盘开启（持久模式）才物化。
    if pax_persist_dir().is_none() {
        return;
    }
    // 门槛与树一致：不过门槛不物化（冷路径走全量回退），残留表一并清
    if items.len() < ZSET_TREE_MIN {
        pax_zset_drop(engine, ns, key);
        return;
    }
    let table = pax_zset_entry(engine, ns, key);
    let mut t = table.lock();
    *t = pax_zset_table_new(engine as *const _ as usize, ns, key);
    // CompactValue 直通（insert_compact_row，零 JSON 中转）——±inf/NaN 的
    // F64 位模式原样落块（CompactValue::F64 无 serde Number 限制）
    for (i, (score, member)) in items.iter().enumerate() {
        let row = [
            pks_common::value::CompactValue::I64(i as i64),
            pks_common::value::CompactValue::F64(*score),
            pks_common::value::CompactValue::String(String::from_utf8_lossy(member).into_owned()),
        ];
        t.insert_compact_row(i as i64, &row);
    }
}

// ---- plan56 L2.5：pax 物化落盘（PKS_RESP_PAX_DIR 开启；持久模式装配） ----
//
// 落盘协议（陈旧防护三重校验——BATCH-29 纪律：加速层永不允许成为事实源）：
// - 文件名 `zsetpax_<stem16>_<version20>_<rows10>.pax`：stem = FNV(ns+key)
//   稳定身份（不含引擎指针，跨重启可寻）；
// - 版本键 = 引擎内 `<TAG><key><RS>V`（u64 单调）——**在 zset_store 数据写
//   之前 bump**：任何崩溃窗口（版本已 bump/数据或文件未落）→ 版本错配
//   → 弃文件重建，绝不读陈旧快照；
// - 加载三重校验：版本匹配 ∧ 计数器干净（无 dirty 位，未收敛的中间态
//   拒载）∧ 行数 == 计数。任一不满足 → 视为无文件（树暖机路径兜底）。
// - 原子写：tmp + rename；同 stem 旧版本文件在刷新成功后清理。

/// 落盘目录（None = 关闭落盘，ephemeral 口径）。读 env 而非 static：
/// server 装配期（resp-server.rs）可默认注入，测试可 override。
#[doc(hidden)]
pub static PAX_DIR_OVERRIDE: std::sync::LazyLock<parking_lot::RwLock<Option<std::path::PathBuf>>> =
    std::sync::LazyLock::new(|| parking_lot::RwLock::new(None));

pub(crate) fn pax_persist_dir() -> Option<std::path::PathBuf> {
    if let Some(d) = PAX_DIR_OVERRIDE.read().clone() {
        return Some(d);
    }
    std::env::var_os("PKS_RESP_PAX_DIR")
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from)
}

/// 目录分片：stem 高 8 位 → 256 子目录（单目录文件数爆炸治理；ext4/NTFS
/// 大目录线性查找退化 + 列目录 O(N²) 是 pks-storage backup.rs 实锤过的坑）。
pub(crate) fn pax_shard_dir(dir: &std::path::Path, stem: u64) -> std::path::PathBuf {
    dir.join(format!("{:02x}", (stem >> 56) as u8))
}

/// 文件身份：FNV-1a(ns + user_key)——跨重启稳定
pub(crate) fn pax_file_stem(ns: &str, key: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in ns.as_bytes().iter().chain(key) {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 版本键：`<TAG_ZSET><user_key><RS>V`
pub(crate) fn pax_version_key(key: &[u8]) -> Vec<u8> {
    let mut k = internal_key(TAG_ZSET, key);
    k.push(MEMBER_SEP);
    k.push(b'V');
    k
}

pub(crate) fn pax_version_get(engine: &PksEngine, ns: &str, key: &[u8]) -> Option<u64> {
    let raw = engine.get(ns, &pax_version_key(key)).ok().flatten()?;
    if raw.len() != 8 {
        return None;
    }
    Some(u64::from_be_bytes(raw[..8].try_into().unwrap()))
}

/// 收敛点版本推进（zset_store 数据写**之前**调用——崩溃窗口保证版本 ≥ 数据）
pub(crate) fn pax_version_bump(engine: &PksEngine, ns: &str, key: &[u8]) {
    if pax_persist_dir().is_none() {
        return; // ephemeral：无落盘协议，版本键无意义（不污染引擎键空间）
    }
    let next = pax_version_get(engine, ns, key).unwrap_or(0) + 1;
    let _ = engine
        .insert(ns, &pax_version_key(key), &next.to_be_bytes());
}

/// 清理同 stem 全部文件（drop 时）+ 版本键
pub(crate) fn pax_files_remove(dir: &std::path::Path, stem: u64) {
    let prefix = format!("zsetpax_{stem:016x}_");
    let shard = pax_shard_dir(dir, stem);
    if let Ok(rd) = std::fs::read_dir(&shard) {
        for e in rd.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(&prefix) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}


/// 读时懒落盘（plan56 L2.5）：树新鲜但盘文件过旧（点写后未整写收敛）→
/// 刷新内存 pax 表 + flush。前置检查避免重复落盘：版本错配（数据已动过）
/// 与行数一致（文件已新）都不落。未开目录 = 零成本。
pub(crate) fn pax_lazy_flush(engine: &PksEngine, ns: &str, key: &[u8], tree: &ZsetTree) {
    let Some(dir) = pax_persist_dir() else { return };
    let stem = pax_file_stem(ns, key);
    // 版本键在但引擎内版本 0 = 从未 bump（从未整写）→ 视作版本 0 起步
    let ver = pax_version_get(engine, ns, key).unwrap_or(0);
    let rows = tree.total;
    let expect = pax_shard_dir(&dir, stem).join(format!("zsetpax_{stem:016x}_{ver:020x}_{rows:010x}.pax"));
    if expect.exists() {
        return; // 文件已新（版本+行数都吻合）
    }
    // 单趟对齐整写收敛的版本语义：bump → refresh → flush（文件落在新版本名）
    let flat = tree.flatten();
    pax_version_bump(engine, ns, key);
    pax_zset_refresh(engine, ns, key, &flat);
    pax_zset_flush(engine, ns, key, rows);
}

/// 收敛点落盘（refresh 尾部调用；目录未开 = no-op）
pub(crate) fn pax_zset_flush(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
    rows: usize,
) {
    let Some(dir) = pax_persist_dir() else { return };
    let stem = pax_file_stem(ns, key);
    let shard = pax_shard_dir(&dir, stem);
    let _ = std::fs::create_dir_all(&shard);
    let ver = pax_version_get(engine, ns, key).unwrap_or(0);
    let final_path = shard.join(format!("zsetpax_{stem:016x}_{ver:020x}_{rows:010x}.pax"));
    let tmp_path = shard.join(format!(".zsetpax_{stem:016x}_{ver:020x}_{rows:010x}.tmp"));
    let table = match pax_zset_entry_readonly(engine, ns, key) {
        Some(t) => t,
        None => return,
    };
    let mut t = table.lock();
    let fields: Vec<String> = vec![PAX_COL_SEQ.into(), PAX_COL_SCORE.into(), PAX_COL_MEMBER.into()];
    if pks_storage::pax_backend::utils::flush_table_to_file(&mut t, &tmp_path, &fields).is_err() {
        let _ = std::fs::remove_file(&tmp_path);
        return;
    }
    if std::fs::rename(&tmp_path, &final_path).is_err() {
        let _ = std::fs::remove_file(&tmp_path);
        return;
    }
    // 同 stem 旧版本清理（保 final_path 自身；文件恒在本 stem 的分片子目录）
    let prefix = format!("zsetpax_{stem:016x}_");
    if let Ok(rd) = std::fs::read_dir(&shard) {
        for e in rd.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(&prefix) && e.path() != final_path {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// 冷加载：三重校验（版本 ∧ 干净 ∧ 行数）通过 → load_table_from_file →
/// 注册进内存条目表。返回 true = 条目就绪。
/// 调用方（pax_zset_range 冷路径）持 registry 分片锁的语义下执行。
pub(crate) fn pax_zset_try_load(engine: &PksEngine, ns: &str, key: &[u8]) -> bool {
    let Some(dir) = pax_persist_dir() else { return false };
    let stem = pax_file_stem(ns, key);
    // 三重校验①②：版本读引擎；计数器干净 + 行数一致
    let Some(ver) = pax_version_get(engine, ns, key) else { return false };
    let mut ck = internal_key(TAG_ZSET, key);
    ck.push(MEMBER_SEP);
    ck.push(COUNTER_SUFFIX);
    let counter = engine
        .get(ns, &ck)
        .ok()
        .flatten()
        .map(|raw| u64::from_be_bytes(raw[..8].try_into().unwrap()));
    let Some(counter) = counter else { return false };
    if counter & DIRTY_MARK != 0 {
        return false; // 未收敛中间态：拒载
    }
    let rows = counter & !DIRTY_MARK;
    let path = pax_shard_dir(&dir, stem).join(format!("zsetpax_{stem:016x}_{ver:020x}_{rows:010x}.pax"));
    if !path.exists() {
        return false;
    }
    let entity = {
        use pks_common::entity::entity_def::EntityDef;
        use pks_common::entity::field::{FieldDef, FieldType};
        EntityDef {
            table_name: format!("__resp_zset__{stem:016x}"),
            fields: vec![
                FieldDef { name: PAX_COL_SEQ.into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: PAX_COL_SCORE.into(), field_type: FieldType::F64, ..Default::default() },
                FieldDef { name: PAX_COL_MEMBER.into(), field_type: FieldType::String, ..Default::default() },
            ],
            ..Default::default()
        }
    };
    let Ok(table) = pks_storage::pax_backend::utils::load_table_from_file(&path, &entity) else {
        let _ = std::fs::remove_file(&path); // 坏文件清掉，走重建
        return false;
    };
    // 注册（对齐 get_or_build 的门槛语义——rows 已由计数校验保证 ≥ 门槛才落盘过）
    let idx = tree_shard_index(ns, key);
    PAX_ZSET_TABLES[idx]
        .write()
        .insert(tree_ident(engine, ns, key), std::sync::Arc::new(parking_lot::Mutex::new(table)));
    true
}

/// 生命周期失效（DEL/RENAME/过期/清键）：连条目带表一起清
pub(crate) fn pax_zset_drop(engine: &PksEngine, ns: &str, key: &[u8]) {
    let idx = tree_shard_index(ns, key);
    PAX_ZSET_TABLES[idx].write().remove(&tree_ident(engine, ns, key));
    // L2.5：文件与版本键随键清除（DEL/RENAME/过期级联）
    if let Some(dir) = pax_persist_dir() {
        pax_files_remove(&dir, pax_file_stem(ns, key));
    }
    let _ = engine.remove(ns, &pax_version_key(key));
}

/// 冷路径范围查询：pax 表存在 → scan_columns_pruned 带 score RangeHint
/// 跳块 → 值级过滤（谓词与树路径逐字一致）→ 全序归位 → LIMIT 截断。
/// 返回 None = 表不存在或空（调用方回退全量路径）。
pub(crate) fn pax_zset_range(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
    min: (f64, bool),
    max: (f64, bool),
    limit: usize,
) -> Option<Vec<(f64, Vec<u8>)>> {
    use pks_common::storage_backend::{NumericOrStr, RangeBound, RangeHint};
    // 条目不在内存（进程重启后首查）→ 尝试从盘加载（三重校验；失败返回
    // None 走树暖机）。注意：此处在 registry 分片锁外，try_load 只写
    // PAX_ZSET_TABLES（自带锁）——无锁序交叉。
    let table = match pax_zset_entry_readonly(engine, ns, key) {
        Some(t) => t,
        None => {
            if !pax_zset_try_load(engine, ns, key) {
                return None;
            }
            pax_zset_entry_readonly(engine, ns, key)?
        }
    };
    let t = table.lock();
    if t.total_rows == 0 {
        return None;
    }
    let mut h = RangeHint { low: None, high: None };
    if min.0.is_finite() {
        h.low = Some(if min.1 {
            RangeBound::Exclusive(NumericOrStr::F64(min.0))
        } else {
            RangeBound::Inclusive(NumericOrStr::F64(min.0))
        });
    }
    if max.0.is_finite() {
        h.high = Some(if max.1 {
            RangeBound::Exclusive(NumericOrStr::F64(max.0))
        } else {
            RangeBound::Inclusive(NumericOrStr::F64(max.0))
        });
    }
    let mut hints = HashMap::new();
    hints.insert(PAX_COL_SCORE.to_string(), h);
    let fields = vec![PAX_COL_SCORE.to_string(), PAX_COL_MEMBER.to_string()];
    let chunks = t.scan_columns_pruned(&fields, &Default::default(), &hints);
    let mut out: Vec<(f64, Vec<u8>)> = Vec::new();
    for chunk in chunks {
        let Some(scol) = chunk.columns.first() else { continue };
        let Some(mcol) = chunk.columns.get(1) else { continue };
        for i in 0..chunk.num_rows() {
            // get_compact 统一取数（typed 逆映射）；null（不该出现，防御）跳过
            let s = match scol.get_compact(i) {
                pks_common::value::CompactValue::F64(v) => v,
                _ => continue,
            };
            let m = match mcol.get_compact(i) {
                pks_common::value::CompactValue::SmallStr(v) => v.as_bytes().to_vec(),
                pks_common::value::CompactValue::String(v) => v.into_bytes(),
                _ => continue,
            };
            let lo_ok = if min.1 { s > min.0 } else { s >= min.0 };
            let hi_ok = if max.1 { s < max.0 } else { s <= max.0 };
            if lo_ok && hi_ok {
                out.push((s, m));
            }
        }
    }
    // 写入序保证块间/块内有序；防御性全排序（LIMIT 截断前必须全序）
    out.sort_by(zset_cmp);
    out.truncate(limit);
    Some(out)
}
