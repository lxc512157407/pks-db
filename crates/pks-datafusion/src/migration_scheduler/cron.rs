use super::*;
/// 检查 cron 表达式是否匹配给定时间。
///
/// 支持 `*`、`N`、`*/N`、`N-M` 四种格式。
pub fn cron_match(cron: &str, dt: &DateTime<Utc>) -> Result<bool, String> {
    let fields: Vec<&str> = cron.split_whitespace().collect();
    let [minute_f, hour_f, day_f, month_f, weekday_f] = fields.as_slice() else {
        return Err(format!(
            "cron expression requires 5 fields, got {}: {cron}",
            fields.len()
        ));
    };

    let minute = match_field(minute_f, 0, 59)?;
    let hour = match_field(hour_f, 0, 23)?;
    let day = match_field(day_f, 1, 31)?;
    let month = match_field(month_f, 1, 12)?;
    // 周几：0=周日,1=周一...6=周六（标准 cron）
    let weekday = match_field(weekday_f, 0, 6)?;

    Ok(minute.contains(&(dt.minute() as i32))
        && hour.contains(&(dt.hour() as i32))
        && day.contains(&(dt.day() as i32))
        && month.contains(&(dt.month() as i32))
        && weekday.contains(&(dt.weekday().num_days_from_sunday() as i32)))
}

/// 解析单个 cron 字段，返回匹配值集合。
pub(crate) fn match_field(field: &str, min: i32, max: i32) -> Result<Vec<i32>, String> {
    // 步进：*/N 或 N-M/S
    if let Some(rest) = field.strip_prefix("*/") {
        let step: i32 = rest.parse().map_err(|_| format!("invalid step: {field}"))?;
        if step <= 0 {
            return Err(format!("step must be > 0: {field}"));
        }
        return Ok((min..=max).step_by(step as usize).collect());
    }
    // 范围：N-M 或 N-M/S（带步进——注释口径的缺失实现，2026-09-17 补齐）
    if field.contains('-') {
        let (range_part, step) = match field.split_once('/') {
            Some((r, s)) => {
                let step: i32 = s.parse().map_err(|_| format!("invalid step: {field}"))?;
                if step <= 0 {
                    return Err(format!("step must be > 0: {field}"));
                }
                (r, step as usize)
            }
            None => (field, 1),
        };
        let parts: Vec<&str> = range_part.splitn(2, '-').collect();
        if parts.len() != 2 {
            return Err(format!("invalid range: {field}"));
        }
        let start: i32 = parts
            .first()
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("invalid range start: {field}"))?;
        let end: i32 = parts
            .get(1)
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| format!("invalid range end: {field}"))?;
        if start > end {
            return Err(format!("range start {start} > end {end}: {field}"));
        }
        return Ok((start..=end).step_by(step).collect());
    }
    // 任意值
    if field == "*" {
        return Ok((min..=max).collect());
    }
    // 固定值
    let val: i32 = field.parse().map_err(|_| format!("invalid value: {field}"))?;
    if val < min || val > max {
        return Err(format!("value {val} out of range [{min}, {max}]"));
    }
    Ok(vec![val])
}

// ===== 调度器（后台 tick）=====

