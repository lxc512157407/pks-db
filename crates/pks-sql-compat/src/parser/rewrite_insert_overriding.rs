//! `INSERT ... OVERRIDING SYSTEM|USER VALUE` 前缀剥除（BATCH-101）。
//!
//! 背景：sqlparser 0.62 不支持 PG 的 `OVERRIDING SYSTEM VALUE` /
//! `OVERRIDING USER VALUE` INSERT 前缀（parser/ast 全库 0 命中）——
//! `INSERT INTO t OVERRIDING SYSTEM VALUE VALUES ...` 直接 ParserError
//!（identity.slt 12 处实锚）。该前缀的 PG 语义是"允许/要求覆盖 identity
//! 列的自动值"——PKS 的 serial 自增列**不拒绝显式值**（用户提供的 PK 值
//! 优先于 auto_id 分配，见 insert_main 的 user_pk_key 优先级），两种前缀
//! 均为无操作，剥除即语义等价。
//!
//! 窄化边界：仅 `INSERT` 语句内、`VALUES|SELECT|(`
//! 之前的 `OVERRIDING SYSTEM VALUE` / `OVERRIDING USER VALUE` 词序列
//!（大小写不敏感、词边界）；引号感知；未命中零扰动。

/// 剥除 INSERT 语句的 OVERRIDING 前缀。
pub fn strip_insert_overriding(sql: &str) -> String {
    let upper = sql.to_ascii_uppercase();
    if !upper.contains("OVERRIDING") {
        return sql.to_string();
    }
    // 必须是 INSERT 语句（词边界），且 OVERRIDING 在 VALUES/SELECT 之前
    let insert_pos = match word_find(&upper, "INSERT") {
        Some(p) => p,
        None => return sql.to_string(),
    };
    let ov_pos = match word_find(&upper, "OVERRIDING") {
        Some(p) if p > insert_pos => p,
        _ => return sql.to_string(),
    };
    // OVERRIDING 后须跟 SYSTEM|USER + VALUE（三词序列）。
    // 返回值 = 序列在 upper 中的**完整消费跨度**（含前导空白——
    // `OVERRIDING␣SYSTEM␣VALUE` 的 ␣ 不在 kw.len() 里，漏算会让 tail
    // 错位到关键字中间）。
    let after_ov = ov_pos + "OVERRIDING".len();
    let rest = &upper[after_ov..];
    let kw_span = ["SYSTEM VALUE", "USER VALUE"].iter().find_map(|kw| {
        let t = rest.trim_start();
        if !t.starts_with(kw) {
            return None;
        }
        let right = kw.len();
        let right_ok =
            right >= t.len() || !(t.as_bytes()[right].is_ascii_alphanumeric() || t.as_bytes()[right] == b'_');
        if right_ok {
            // 消费跨度 = 前导空白 + 关键字
            Some((rest.len() - t.len()) + kw.len())
        } else {
            None
        }
    });
    let Some(kw_span) = kw_span else {
        return sql.to_string();
    };
    // 序列之后必须跟 VALUES/SELECT/( ——否则不是标准 INSERT 形态，零扰动
    let tail = &upper[after_ov + kw_span..];
    let tail_ok = tail.trim_start().starts_with("VALUES")
        || tail.trim_start().starts_with("SELECT")
        || tail.trim_start().starts_with('(');
    if !tail_ok {
        return sql.to_string();
    }
    // 剥除 [ov_pos, after_ov + kw_span)，并吞掉序列尾随空白；上一 token
    // （表名/列清单）与 VALUES 之间保留一个空格分隔（cut_start 停在
    // 上一 token 结尾，不吞它后面的空白——两侧都吞会导致 token 粘连）。
    let cut_end = {
        let mut e = after_ov + kw_span;
        while e < sql.len() && sql.as_bytes()[e].is_ascii_whitespace() {
            e += 1;
        }
        e
    };
    let cut_start = {
        let mut s = ov_pos;
        while s > 0 && sql.as_bytes()[s - 1].is_ascii_whitespace() {
            s -= 1;
        }
        s
    };
    format!("{} {}", &sql[..cut_start], sql[cut_end..].trim_start())
}

fn word_find(hay_upper: &str, w: &str) -> Option<usize> {
    let b = hay_upper.as_bytes();
    let n = b.len();
    let wb = w.as_bytes();
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let mut from = 0usize;
    while let Some(rel) = hay_upper[from..].find(w) {
        let pos = from + rel;
        let left_ok = pos == 0 || !ident(b[pos - 1]);
        let right = pos + w.len();
        let right_ok = right >= n || !ident(b[right]);
        if left_ok && right_ok {
            return Some(pos);
        }
        from = pos + wb.len().max(1);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_system_value() {
        let out = strip_insert_overriding(
            "INSERT INTO itest5 OVERRIDING SYSTEM VALUE VALUES (-2, 'bb'), (-3, 'cc')",
        );
        assert_eq!(out, "INSERT INTO itest5 VALUES (-2, 'bb'), (-3, 'cc')");
    }

    #[test]
    fn strips_user_value_lowercase() {
        let out = strip_insert_overriding(
            "insert into t overriding user value values (1, DEFAULT)",
        );
        assert_eq!(out, "insert into t values (1, DEFAULT)");
    }

    #[test]
    fn plain_insert_untouched() {
        let sql = "INSERT INTO t VALUES (1)";
        assert_eq!(strip_insert_overriding(sql), sql);
    }

    #[test]
    fn overriding_other_context_untouched() {
        // 非 INSERT 语句 / 序列不完整，零扰动
        let sql = "SELECT 'overriding system value' AS x";
        assert_eq!(strip_insert_overriding(sql), sql);
        let sql2 = "INSERT INTO t OVERRIDING VALUES (1)";
        assert_eq!(strip_insert_overriding(sql2), sql2);
    }

    #[test]
    fn overriding_select_form() {
        let out =
            strip_insert_overriding("INSERT INTO t OVERRIDING USER VALUE SELECT * FROM s");
        assert_eq!(out, "INSERT INTO t SELECT * FROM s");
    }
}
