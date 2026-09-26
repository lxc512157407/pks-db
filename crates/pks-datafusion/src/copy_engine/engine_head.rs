use super::*;

/// 数据写入模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteMode {
    /// 追加（新增数据，不覆盖）。
    Append,
    /// 覆盖（删除目标表全部数据后再写入）。
    Overwrite,
    /// Upsert（按主键匹配：存在则更新，不存在则插入）。
    Upsert,
}

// ===== 复制统计 =====

/// 复制操作统计。
#[derive(Debug, Clone, Default)]
pub struct CopyStats {
    /// 实际复制行数。
    pub rows_copied: i64,
    /// 外部源总行数（condition 限定前的总数，可能为 0 表示未知）。
    pub rows_in_source: i64,
    /// 跳过行数（类型转换失败）。
    pub rows_skipped: i64,
    /// 复制耗时（秒）。
    pub elapsed_secs: f64,
    /// 本次写入的自增主键区间下界（最负值，如 -200）。
    /// 用于精确回滚——按此区间逐 key 删除即可，不影响其它版本数据。
    pub key_range_min: Option<i64>,
    /// 本次写入的自增主键区间上界（最接近 0 的值，如 -1）。
    pub key_range_max: Option<i64>,
}

/// 校验 WHERE condition 字符串——防止 SQL 注入。
///
/// 允许：布尔表达式（`1=1`、`id > 10 AND name LIKE 'a%'`、`status IN (1,2)`）。
/// 禁止：分号（多语句）、DDL/DML 关键字（INSERT/UPDATE/DELETE/DROP/CREATE/ALTER/TRUNCATE/GRANT/REVOKE）、
/// 注释（`--`、`/* */`）。
///
/// 这不是完美的 SQL 解析器，但能拦截最常见的注入向量。
/// 深层防护依赖 DataFusion 自身解析层（拒绝多语句）。
pub fn validate_condition(condition: &str) -> PksResult<()> {
    let lower = condition.to_ascii_lowercase();

    // 禁止分号（多语句注入）
    if lower.contains(';') {
        return Err(crate::error::PksError::StorageError(
            "semicolons (;) are not allowed in WHERE clauses".into(),
        ));
    }

    // 禁止 SQL 注释
    if lower.contains("--") || lower.contains("/*") || lower.contains("*/") {
        return Err(crate::error::PksError::StorageError(
            "SQL comments are not allowed in WHERE clauses".into(),
        ));
    }

    // 禁止 DDL/DML 关键字（作为独立词，避免误匹配字段名如 "updated_at"）
    let forbidden = [
        "insert ",
        "update ",
        "delete ",
        "drop ",
        "create ",
        "alter ",
        "truncate ",
        "grant ",
        "revoke ",
        "exec ",
        "execute ",
        "merge ",
        "replace ",
    ];
    for kw in &forbidden {
        if lower.contains(kw) {
            return Err(crate::error::PksError::ValidationError(format!(
                "keyword not allowed in WHERE clause: {}",
                kw.trim()
            )));
        }
    }

    Ok(())
}

// ===== 复制引擎 =====

/// 统一复制引擎。
///
/// 持有 PKS-DB 引用和 DataFusion 会话上下文，负责把外部表数据搬到 PKS 本地。
pub struct CopyEngine<'a> {
    pub(crate) db: &'a PksDb,
    pub(crate) session: &'a PksSessionContext,
    /// 单批写入的行数（防 OOM 的分批粒度）。
    /// 默认 10_000，可通过 `with_batch_size()` 覆盖（性能调优面板暴露）。
    pub(crate) batch_size: usize,
    // ===== §十 性能调优配置 =====
    /// 并行度（Arrow 解码并行线程数，写入仍串行因表级 2PL 锁）。
    pub(crate) parallelism: usize,
    /// 缓冲区大小（MB）。
    pub(crate) buffer_mb: usize,
    /// 内存限制（MB，超过后分批写入）。
    pub(crate) memory_limit_mb: usize,
    /// 启用压缩（影响导出 parquet 时的 codec 选择）。
    pub(crate) enable_compression: bool,
    /// 启用向量化写入（批量构造 CompactValue，跳过 per-row HashMap）。
    pub(crate) enable_vectorized_write: bool,
    /// 启用数据加密（写入前对 String 值 SM4-CBC 加密）。
    pub(crate) enable_encryption: bool,
    /// 启用校验和（每批写入后计算 CRC32，记录到日志）。
    pub(crate) enable_checksum: bool,
}

