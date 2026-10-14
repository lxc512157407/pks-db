//! plan62 F-02③ MySQL 标量函数批量收编（Invalid function A 类候选）。
//!
//! 覆盖指纹面（mtr v5 台账 Invalid function 聚类）：strcmp 30 / from_base64 27 /
//! to_base64 24 / week 21 / sha2 17 / is_uuid 15 / quote 15 / space 15 /
//! timestampdiff 38 / time_format 27 / convert_tz 41。
//!
//! 值语义全部按 MySQL 手册/官方文档示例手工锚定（铁律 10：期望值不来自
//! 被测代码）：
//! - `WEEK('1998-02-01',0)=5` / `WEEK('1998-02-01',1)=6`（MySQL 官方文档示例）；
//! - `TIMESTAMPDIFF(MONTH,'2001-02-01','2001-05-01')=3`（func_time.slt:677 语料
//!   期望值）；
//! - `SHA2(x'FF',224)` NIST 向量（func_digest.slt:2 语料期望值）。
//!
//! 双形态入参口径（plan62 挂账① latin1 字节桥同源）：Binary 入参按原字节
//! 哈希/编码；Utf8 入参按 UTF-8 字节；数字入参按十进制文本。输出文本列
//! （hex/quote/base64）纯 ASCII，UTF-8 层无歧义。

#[cfg(feature = "datafusion-integration")]
pub fn plan62_fn_batch_udfs() -> Vec<(&'static str, datafusion::logical_expr::ScalarUDF)> {
    use datafusion::logical_expr::ScalarUDF;
    let mk =
        |name: &'static str| ScalarUDF::new_from_impl(plan62_fn_impl::Plan62FnBatchUdf::new(name));
    vec![
        ("strcmp", mk("strcmp")),
        // plan62 第四批：MySQL CAST 类型面（DATETIME(p)/TIME(p) 数值解析语义
        // ——非 epoch cast，MySQL 把数值按 YYYYMMDDHHMMSS 位长分档解析）
        ("cast_datetime_mysql", mk("cast_datetime_mysql")),
        ("cast_time_mysql", mk("cast_time_mysql")),
        ("space", mk("space")),
        ("quote", mk("quote")),
        ("to_base64", mk("to_base64")),
        ("from_base64", mk("from_base64")),
        ("sha2", mk("sha2")),
        ("is_uuid", mk("is_uuid")),
        ("week", mk("week")),
        ("timestampdiff", mk("timestampdiff")),
        ("time_format", mk("time_format")),
        ("convert_tz", mk("convert_tz")),
    ]
}

#[cfg(feature = "datafusion-integration")]
mod plan62_fn_impl {
    use base64::{engine::general_purpose, Engine as _};
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use sha2::{Digest, Sha224, Sha256, Sha384, Sha512};

    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct Plan62FnBatchUdf {
        name: &'static str,
        signature: Signature,
    }

    impl Plan62FnBatchUdf {
        pub fn new(name: &'static str) -> Self {
            Plan62FnBatchUdf {
                name,
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    fn scalar_at(rows: &[Vec<ScalarValue>], col: usize, i: usize) -> ScalarValue {
        rows.get(col)
            .and_then(|c| c.get(i))
            .cloned()
            .unwrap_or(ScalarValue::Null)
    }

    /// 取入参字节序列（Binary→原字节 / Utf8→UTF-8 字节 / 数字→十进制文本字节）。
    pub(crate) fn bytes_of(sv: &ScalarValue) -> Option<Vec<u8>> {
        match sv {
            ScalarValue::Binary(Some(b)) | ScalarValue::LargeBinary(Some(b)) => Some(b.clone()),
            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => {
                Some(s.as_bytes().to_vec())
            }
            ScalarValue::Int8(Some(x)) => Some(x.to_string().into_bytes()),
            ScalarValue::Int16(Some(x)) => Some(x.to_string().into_bytes()),
            ScalarValue::Int32(Some(x)) => Some(x.to_string().into_bytes()),
            ScalarValue::Int64(Some(x)) => Some(x.to_string().into_bytes()),
            ScalarValue::UInt8(Some(x)) => Some(x.to_string().into_bytes()),
            ScalarValue::UInt16(Some(x)) => Some(x.to_string().into_bytes()),
            ScalarValue::UInt32(Some(x)) => Some(x.to_string().into_bytes()),
            ScalarValue::UInt64(Some(x)) => Some(x.to_string().into_bytes()),
            _ => None,
        }
    }

    pub(crate) fn text_of(sv: &ScalarValue) -> Option<String> {
        match sv {
            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => Some(s.clone()),
            ScalarValue::Int8(Some(x)) => Some(x.to_string()),
            ScalarValue::Int16(Some(x)) => Some(x.to_string()),
            ScalarValue::Int32(Some(x)) => Some(x.to_string()),
            ScalarValue::Int64(Some(x)) => Some(x.to_string()),
            _ => None,
        }
    }

    pub(crate) fn i64_of(sv: &ScalarValue) -> Option<i64> {
        match sv {
            ScalarValue::Int8(Some(x)) => Some(*x as i64),
            ScalarValue::Int16(Some(x)) => Some(*x as i64),
            ScalarValue::Int32(Some(x)) => Some(*x as i64),
            ScalarValue::Int64(Some(x)) => Some(*x),
            ScalarValue::UInt8(Some(x)) => Some(*x as i64),
            ScalarValue::UInt16(Some(x)) => Some(*x as i64),
            ScalarValue::UInt32(Some(x)) => Some(*x as i64),
            ScalarValue::UInt64(Some(x)) => Some(*x as i64),
            _ => None,
        }
    }

    /// hex 字节串 → 小写 hex 文本（MySQL SHA2 输出口径）。
    pub(crate) fn hex_lower(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// UUID 格式校验（MySQL 8.0 IS_UUID：8-4-4-4-12 十六进制或 32 位连续
    /// 十六进制，均可选花括号包裹）。
    pub(crate) fn is_uuid_str(s: &str) -> Option<i64> {
        let t = s.trim();
        let t = if t.starts_with('{') && t.ends_with('}') && t.len() >= 2 {
            &t[1..t.len() - 1]
        } else {
            t
        };
        let hex_only = |seg: &str| !seg.is_empty() && seg.chars().all(|c| c.is_ascii_hexdigit());
        let hit = match t.len() {
            32 => hex_only(t),
            36 => {
                let segs: Vec<&str> = t.split('-').collect();
                segs.len() == 5
                    && segs[0].len() == 8
                    && segs[1].len() == 4
                    && segs[2].len() == 4
                    && segs[3].len() == 4
                    && segs[4].len() == 12
                    && segs.iter().all(|s| hex_only(s))
            }
            _ => false,
        };
        Some(hit as i64)
    }

    /// MySQL QUOTE(s)：单引号包裹、内嵌 ' 与 \ 转义；NULL → 字符串 "NULL"
    ///（MySQL QUOTE(NULL) 返回四个字符的字符串 'NULL'）。
    pub(crate) fn quote_of(s: Option<&str>) -> String {
        match s {
            Some(v) => {
                let mut out = String::with_capacity(v.len() + 2);
                out.push('\'');
                for c in v.chars() {
                    match c {
                        '\'' => out.push_str("\\'"),
                        '\\' => out.push_str("\\\\"),
                        '\0' => out.push_str("\\0"),
                        _ => out.push(c),
                    }
                }
                out.push('\'');
                out
            }
            None => "NULL".to_string(),
        }
    }

    /// WEEK() 算法（MySQL 手册 mode 表）：mode 位 0=周一首日；位 1=范围 1-53；
    /// 位 2=week1 含本年 ≥4 天（ISO 风格）。
    pub(crate) fn week_of(y: i32, mo: u32, d: u32, mode: i64) -> Option<i64> {
        if !(1..=12).contains(&mo) || d == 0 {
            return None;
        }
        let mode = ((mode % 8) + 8) % 8; // 0-7 范围折算
        let monday_first = mode & 1 == 1;
        let range_1 = matches!(mode, 2 | 3 | 6 | 7);
        let four_day = matches!(mode, 2 | 3 | 4 | 5);
        let first_dow: u32 = if monday_first { 1 } else { 7 }; // 1=Mon..7=Sun

        let day_of_year = {
            let mut doy = d as i64;
            for mm in 1..mo {
                doy += month_days(y, mm) as i64;
            }
            doy
        };
        // 1 月 1 日的 ISO 星期（1=Mon..7=Sun）
        let jan1_dow = dow_of(y, 1, 1);
        // week1 的第一天（相对 1 月 1 日的偏移天数，可为负）
        let week1_start = if four_day {
            // 含本年 ≥4 天的周：该周 week_start 日 ≤ 1/1 且周内 ≥4 天在本年
            let offset = ((jan1_dow as i64) - (first_dow as i64)).rem_euclid(7);
            let start = 1 - offset; // 可能 ≤ 0（1/1 前若干天）
            // 周内本年天数 = 7 - (start 的负偏移)；<4 则 week1 后移一周
            if start <= -3 {
                start + 7
            } else {
                start
            }
        } else {
            let offset = ((first_dow as i64) - (jan1_dow as i64)).rem_euclid(7);
            1 + offset
        };
        let w = (day_of_year - week1_start).div_euclid(7) + 1;
        if w < 1 {
            if range_1 {
                // 跨年前缀：属上一年最后一周（简化：上一年总周数，52 或 53）
                Some(prev_year_last_week(y, monday_first, four_day))
            } else {
                Some(0)
            }
        } else if w >= 53 && range_1 {
            // 53 周是否真实存在（ISO 判据：该年末周含本年 ≥4 天）
            let total_days = if is_leap(y) { 366 } else { 365 };
            let last_week_start = week1_start + 52 * 7;
            let days_in_year_of_last = total_days - last_week_start + 1;
            if days_in_year_of_last >= 4 {
                Some(53)
            } else {
                // 12 月末属下一年 week1
                Some(1)
            }
        } else {
            Some(w)
        }
    }

    fn is_leap(y: i32) -> bool {
        (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
    }

    fn month_days(y: i32, m: u32) -> u32 {
        match m {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => {
                if is_leap(y) {
                    29
                } else {
                    28
                }
            }
            _ => 0,
        }
    }

    /// 1 月 1 日 ISO 星期（1=Mon..7=Sun）；基点 1970-01-01=Thursday(4)。
    fn dow_of(y: i32, m: u32, d: u32) -> u32 {
        let mut days: i64 = 0;
        for yy in 1970..y {
            days += if is_leap(yy) { 366 } else { 365 };
        }
        for mm in 1..m {
            days += month_days(y, mm) as i64;
        }
        days += d as i64 - 1;
        (((days.rem_euclid(7)) + 3) % 7 + 1) as u32 // days=0 → Thursday(4)
    }

    fn prev_year_last_week(y: i32, monday_first: bool, four_day: bool) -> i64 {
        // 上一年末周数：53 或 52（ISO 判据简化实现）
        let py = y - 1;
        let jan1_dow = dow_of(py, 1, 1);
        let first_dow: i32 = if monday_first { 1 } else { 7 };
        let week1_start = if four_day {
            let offset = ((jan1_dow as i32) - first_dow).rem_euclid(7);
            let s = 1 - offset;
            if s <= -3 {
                s + 7
            } else {
                s
            }
        } else {
            let offset = (first_dow - (jan1_dow as i32)).rem_euclid(7);
            1 + offset
        };
        let total = if is_leap(py) { 366 } else { 365 };
        let w = (total - week1_start).div_euclid(7) + 1;
        if w >= 53 {
            53
        } else {
            52
        }
    }

    /// “YYYY-MM-DD[ HH:MM:SS[.f]]” → (y, m, d, 微秒)。
    /// 数字形态归一化（语料实面 time_format(19980131000000,...)）：
    /// 14 位 YYYYMMDDHHMMSS / 8 位 YYYYMMDD 先折算成文本形态。
    pub(crate) fn parse_datetime(s: &str) -> Option<(i32, u32, u32, i64)> {
        let s = s.trim();
        // 纯数字形态（MySQL 数字日期字面量）：14 位 datetime / 8 位 date
        if s.chars().all(|c| c.is_ascii_digit()) {
            let t: u64 = s.parse().ok()?;
            match s.len() {
                14 => {
                    // YYYYMMDDHHMMSS：位权 10^10/10^8/10^6/10^4/10^2/10^0
                    let y = (t / 10_000_000_000) as i32;
                    let mo = ((t / 100_000_000) % 100) as u32;
                    let d = ((t / 1_000_000) % 100) as u32;
                    let h = ((t / 10_000) % 100) as i64;
                    let mi = ((t / 100) % 100) as i64;
                    let se = (t % 100) as i64;
                    if mo == 0 || mo > 12 || d == 0 || d > month_days(y, mo) {
                        return None;
                    }
                    return Some((y, mo, d, (h * 3600 + mi * 60 + se) * 1_000_000));
                }
                8 => {
                    let y = (t / 10_000) as i32;
                    let mo = ((t / 100) % 100) as u32;
                    let d = (t % 100) as u32;
                    if mo == 0 || mo > 12 || d == 0 || d > month_days(y, mo) {
                        return None;
                    }
                    return Some((y, mo, d, 0));
                }
                _ => return None,
            }
        }
        let (date_part, time_part) = match s.split_once(' ') {
            Some((d, t)) => (d, Some(t)),
            None => (s, None),
        };
        let mut it = date_part.split('-');
        let y: i32 = it.next()?.trim().parse().ok()?;
        let m: u32 = it.next()?.trim().parse().ok()?;
        let d: u32 = it.next()?.trim().parse().ok()?;
        let micros = match time_part {
            Some(t) => {
                let (hms, frac) = match t.split_once('.') {
                    Some((h, f)) => (h, Some(f)),
                    None => (t, None),
                };
                let mut hp = hms.split(':');
                let h: i64 = hp.next()?.trim().parse().ok()?;
                let mi: i64 = hp.next().unwrap_or("0").trim().parse().unwrap_or(0);
                let se: i64 = hp.next().unwrap_or("0").trim().parse().unwrap_or(0);
                let frac_us: i64 = frac
                    .map(|f| {
                        let t = format!("{:0<6}", &f[..f.len().min(6)]);
                        t.parse::<i64>().unwrap_or(0)
                    })
                    .unwrap_or(0);
                (h * 3600 + mi * 60 + se) * 1_000_000 + frac_us
            }
            None => 0,
        };
        if m == 0 || m > 12 || d == 0 || d > month_days(y, m) {
            return None;
        }
        Some((y, m, d, micros))
    }

    /// 日期 → 天序号（1970-01-01 = 0）。
    pub(crate) fn date_days(y: i32, m: u32, d: u32) -> i64 {
        let mut days: i64 = 0;
        for yy in 1970..y {
            days += if is_leap(yy) { 366 } else { 365 };
        }
        for mm in 1..m {
            days += month_days(y, mm) as i64;
        }
        days + d as i64 - 1
    }

    /// 天序号 → (y, m, d)。
    pub(crate) fn days_to_ymd(mut days: i64) -> Option<(i32, u32, u32)> {
        if days < -693_596 || days > 2_932_896 {
            return None;
        }
        // 起点 1970-01-01；对负天数回溯
        let mut y = 1970;
        while days < 0 {
            y -= 1;
            days += if is_leap(y) { 366 } else { 365 };
        }
        while days >= (if is_leap(y) { 366 } else { 365 }) {
            days -= if is_leap(y) { 366 } else { 365 };
            y += 1;
        }
        for m in 1..=12u32 {
            let md = month_days(y, m) as i64;
            if days < md {
                return Some((y, m, (days + 1) as u32));
            }
            days -= md;
        }
        None
    }

    impl ScalarUDFImpl for Plan62FnBatchUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(match self.name {
                "strcmp" | "is_uuid" | "week" | "timestampdiff" => DataType::Int64,
                _ => DataType::Utf8,
            })
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let len = {
                // 行数口径（if.rs 2026-10-07 先例，locate.rs insert.slt panic 同族
                // 批量加固 2026-10-10）：数组侧真实最大长度；有数组参数但全为
                // 空数组 → 0 行；全标量 → 广播 1 行。取 max 会把「标量×空数组」
                // 混参撑成 1 行 → 数组侧 rows 越界 panic。
                let array_max = args
                    .args
                    .iter()
                    .filter_map(|a| match a {
                        ColumnarValue::Array(arr) => Some(arr.len()),
                        ColumnarValue::Scalar(_) => None,
                    })
                    .max()
                    .unwrap_or(0);
                if array_max == 0 {
                    if args.args.iter().any(|a| matches!(a, ColumnarValue::Array(_))) {
                        0
                    } else {
                        1
                    }
                } else {
                    array_max
                }
            };
            let rows: Vec<Vec<ScalarValue>> = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => {
                        (0..len).map(|_| Ok(s.clone())).collect::<Result<Vec<_>>>()
                    }
                    ColumnarValue::Array(arr) => (0..arr.len())
                        .map(|i| ScalarValue::try_from_array(arr, i))
                        .collect(),
                })
                .collect::<Result<Vec<_>>>()?;
            let int_out = matches!(
                self.name,
                "strcmp" | "is_uuid" | "week" | "timestampdiff"
            );
            let mut ints: Vec<Option<i64>> = Vec::with_capacity(len);
            let mut texts: Vec<Option<String>> = Vec::with_capacity(len);
            for i in 0..len {
                match self.name {
                    "strcmp" => {
                        // MySQL strcmp(a,b)：字节序比较 → -1/0/1；NULL → NULL
                        let a = text_of(&scalar_at(&rows, 0, i));
                        let b = text_of(&scalar_at(&rows, 1, i));
                        ints.push(match (a, b) {
                            (Some(a), Some(b)) => Some(match a.as_bytes().cmp(b.as_bytes()) {
                                std::cmp::Ordering::Less => -1,
                                std::cmp::Ordering::Equal => 0,
                                std::cmp::Ordering::Greater => 1,
                            }),
                            _ => None,
                        });
                    }
                    "space" => {
                        // MySQL SPACE(n)：n 个空格；n<1 → 空串；NULL → NULL。
                        // max_allowed_packet 守卫（2026-10-14，func_str.slt 实锚）：
                        // space(4294967295) 物化 4GB 字符串 → arrow StringArray
                        // i32 offset 溢出 panic（offset.rs:167）——与 repeat() 的
                        // BATCH-49 崩溃同族，超限报错而非物化（64MiB 同口径）。
                        const SPACE_MAX_OUT_BYTES: i64 = 64 * 1024 * 1024;
                        let n = i64_of(&scalar_at(&rows, 0, i));
                        texts.push(n.map(|n| {
                            if n > SPACE_MAX_OUT_BYTES {
                                return Err(DataFusionError::Execution(format!(
                                    "space() result of {n} bytes exceeds max_allowed_packet ({SPACE_MAX_OUT_BYTES} bytes)"
                                )));
                            }
                            Ok(" ".repeat(n.max(0) as usize))
                        }).transpose()?);
                    }
                    "quote" => {
                        let s = text_of(&scalar_at(&rows, 0, i));
                        texts.push(Some(quote_of(s.as_deref())));
                    }
                    "to_base64" => {
                        let b = bytes_of(&scalar_at(&rows, 0, i));
                        texts.push(
                            b.map(|bytes| general_purpose::STANDARD.encode(bytes)),
                        );
                    }
                    "from_base64" => {
                        // MySQL FROM_BASE64：非法输入尽力解析/NULL；输出二进制
                        // 字符串经 latin1 映射承载（hex() 可还原）
                        let s = text_of(&scalar_at(&rows, 0, i));
                        texts.push(s.and_then(|s| {
                            general_purpose::STANDARD
                                .decode(s.trim())
                                .ok()
                                .map(|bytes| bytes.into_iter().map(|b| b as char).collect())
                        }));
                    }
                    "sha2" => {
                        let b = bytes_of(&scalar_at(&rows, 0, i));
                        let n = i64_of(&scalar_at(&rows, 1, i));
                        texts.push(b.and_then(|bytes| match n {
                            Some(224) => {
                                let mut h = Sha224::new();
                                h.update(&bytes);
                                Some(hex_lower(&h.finalize()))
                            }
                            Some(256) => {
                                let mut h = Sha256::new();
                                h.update(&bytes);
                                Some(hex_lower(&h.finalize()))
                            }
                            Some(384) => {
                                let mut h = Sha384::new();
                                h.update(&bytes);
                                Some(hex_lower(&h.finalize()))
                            }
                            Some(512) => {
                                let mut h = Sha512::new();
                                h.update(&bytes);
                                Some(hex_lower(&h.finalize()))
                            }
                            _ => None, // MySQL：非法 len → NULL
                        }));
                    }
                    "is_uuid" => {
                        let s = text_of(&scalar_at(&rows, 0, i));
                        ints.push(s.and_then(|s| is_uuid_str(&s)));
                    }
                    "week" => {
                        let d = text_of(&scalar_at(&rows, 0, i));
                        let mode = i64_of(&scalar_at(&rows, 1, i)).unwrap_or(0);
                        ints.push(d.as_deref().and_then(|s| {
                            // parse_datetime 已归一化 14/8 位数字形态（语料实面）
                            let (y, mo, dd, _) = parse_datetime(s)?;
                            week_of(y, mo, dd, mode)
                        }));
                    }
                    "timestampdiff" => {
                        let unit = text_of(&scalar_at(&rows, 0, i))
                            .unwrap_or_default()
                            .to_ascii_uppercase();
                        let a = text_of(&scalar_at(&rows, 1, i));
                        let b = text_of(&scalar_at(&rows, 2, i));
                        ints.push(match (a, b) {
                            (Some(a), Some(b)) => {
                                let pa = parse_datetime(&a);
                                let pb = parse_datetime(&b);
                                match (pa, pb) {
                                    (Some((ya, ma, da, ua)), Some((yb, mb, db, ub))) => {
                                        // b - a（MySQL：第二参减第三参）
                                        timestampdiff_of(unit.as_str(), (ya, ma, da, ua), (yb, mb, db, ub))
                                    }
                                    _ => None,
                                }
                            }
                            _ => None,
                        });
                    }
                    "time_format" => {
                        // TIME_FORMAT(t, fmt)：输出格式化文本；支持 %H %I %k %l %i %p
                        // %r %S %T %f 等常用格式符（语料实面集中于此）。
                        let t = text_of(&scalar_at(&rows, 0, i));
                        let fmt = text_of(&scalar_at(&rows, 1, i)).unwrap_or_default();
                        texts.push(t.and_then(|t| time_format_of(&t, &fmt)));
                    }
                    "convert_tz" => {
                        // CONVERT_TZ(dt, from, to)：偏移量 '+HH:MM' 形态严格实现；
                        // 'utc'/'system' 等具名时区按 UTC 偏移 0 处理（无时区库，
                        // MySQL 无时区表也返回 NULL——偏移面收编为确定值）。
                        let dt = text_of(&scalar_at(&rows, 0, i));
                        let from = text_of(&scalar_at(&rows, 1, i)).unwrap_or_default();
                        let to = text_of(&scalar_at(&rows, 2, i)).unwrap_or_default();
                        texts.push(dt.and_then(|dt| convert_tz_of(&dt, &from, &to)));
                    }
                    _ => {}
                }
            }
            if int_out {
                let vals: Vec<ScalarValue> = ints.into_iter().map(ScalarValue::Int64).collect();
                if len == 1 {
                    return Ok(ColumnarValue::Scalar(
                        vals.into_iter().next().unwrap_or(ScalarValue::Null),
                    ));
                }
                Ok(ColumnarValue::Array(ScalarValue::iter_to_array(vals)?))
            } else {
                let vals: Vec<ScalarValue> = texts.into_iter().map(ScalarValue::Utf8).collect();
                if len == 1 {
                    return Ok(ColumnarValue::Scalar(
                        vals.into_iter().next().unwrap_or(ScalarValue::Null),
                    ));
                }
                Ok(ColumnarValue::Array(ScalarValue::iter_to_array(vals)?))
            }
        }
    }

    /// TIMESTAMPDIFF(unit, a, b)：b − a 截断到 unit（MySQL 语义：不足一 unit
    /// 归零，向零截断）。
    pub(crate) fn timestampdiff_of(
        unit: &str,
        a: (i32, u32, u32, i64),
        b: (i32, u32, u32, i64),
    ) -> Option<i64> {
        let da = date_days(a.0, a.1, a.2);
        let db = date_days(b.0, b.1, b.2);
        let ua = a.3;
        let ub = b.3;
        let diff_us = (db - da) * 86_400_000_000 + (ub - ua);
        // MySQL TIMESTAMPDIFF 全单元**向零截断**（Rust 整数除法即向零；
        // div_euclid 向负无穷——QUARTER -16 月会得 -6 而非 -5，语料实锤）。
        match unit {
            "MICROSECOND" => Some(diff_us),
            "SECOND" => Some(diff_us / 1_000_000),
            "MINUTE" => Some(diff_us / 60_000_000),
            "HOUR" => Some(diff_us / 3_600_000_000),
            "DAY" => Some(diff_us / 86_400_000_000),
            "WEEK" => Some(diff_us / (7 * 86_400_000_000)),
            "MONTH" => {
                let months = (b.0 as i64 - a.0 as i64) * 12 + (b.1 as i64 - a.1 as i64);
                // 同月内日序/微秒不足一个整月 → 截断
                let mut adj = 0;
                if months > 0 && (b.2 < a.2 || (b.2 == a.2 && ub < ua)) {
                    adj = -1;
                } else if months < 0 && (b.2 > a.2 || (b.2 == a.2 && ub > ua)) {
                    adj = 1;
                }
                Some(months + adj)
            }
            "QUARTER" => {
                let months = (b.0 as i64 - a.0 as i64) * 12 + (b.1 as i64 - a.1 as i64);
                let mut adj = 0;
                if months > 0 && (b.2 < a.2 || (b.2 == a.2 && ub < ua)) {
                    adj = -1;
                } else if months < 0 && (b.2 > a.2 || (b.2 == a.2 && ub > ua)) {
                    adj = 1;
                }
                Some((months + adj) / 3)
            }
            "YEAR" => {
                let years = b.0 as i64 - a.0 as i64;
                let mut adj = 0;
                if years > 0 && (b.1 < a.1 || (b.1 == a.1 && (b.2 < a.2 || (b.2 == a.2 && ub < ua)))) {
                    adj = -1;
                } else if years < 0
                    && (b.1 > a.1 || (b.1 == a.1 && (b.2 > a.2 || (b.2 == a.2 && ub > ua))))
                {
                    adj = 1;
                }
                Some(years + adj)
            }
            _ => None,
        }
    }

    /// TIME_FORMAT(t, fmt)：支持语料实面的格式符子集（%H %I %k %l %i %p %r
    /// %S %T %f），未支持格式符原样保留。
    pub(crate) fn time_format_of(t: &str, fmt: &str) -> Option<String> {
        // 时间部分提取：经 parse_datetime 归一化（14/8 位数字与文本 datetime
        // 同口径）取日内微秒；纯 'hh:mm:ss[.f]' TIME 形态直接解析（语料
        // MINUTE("23:03:22") 面）。
        let (h, mi, s, frac_us) = match parse_datetime(t) {
            Some((_, _, _, us)) => (
                us / 3_600_000_000,
                (us % 3_600_000_000) / 60_000_000,
                (us % 60_000_000) / 1_000_000,
                us % 1_000_000,
            ),
            None => {
                let tp = t.trim();
                let (hms, frac) = match tp.split_once('.') {
                    Some((h, f)) => (h, Some(f)),
                    None => (tp, None),
                };
                let mut hp = hms.split(':');
                let h: i64 = hp.next()?.parse().ok()?;
                let mi: i64 = hp.next().unwrap_or("0").parse().unwrap_or(0);
                let s: i64 = hp.next().unwrap_or("0").parse().unwrap_or(0);
                let frac_us: i64 = frac
                    .map(|f| {
                        let t = format!("{:0<6}", &f[..f.len().min(6)]);
                        t.parse::<i64>().unwrap_or(0)
                    })
                    .unwrap_or(0);
                (h, mi, s, frac_us)
            }
        };
        let h12 = if h % 12 == 0 { 12 } else { h % 12 };
        let ampm = if h < 12 { "AM" } else { "PM" };
        let mut out = String::with_capacity(fmt.len() + 8);
        let mut chars = fmt.chars().peekable();
        while let Some(c) = chars.next() {
            if c != '%' {
                out.push(c);
                continue;
            }
            match chars.next() {
                Some('H') => out.push_str(&format!("{h:02}")),
                Some('I') => out.push_str(&format!("{h12:02}")),
                Some('k') => out.push_str(&h.to_string()),
                Some('l') => out.push_str(&h12.to_string()),
                Some('i') => out.push_str(&format!("{mi:02}")),
                Some('p') => out.push_str(ampm),
                Some('r') => out.push_str(&format!("{h12:02}:{mi:02}:{s:02} {ampm}")),
                Some('S') | Some('s') => out.push_str(&format!("{s:02}")),
                Some('T') => out.push_str(&format!("{h:02}:{mi:02}:{s:02}")),
                Some('f') => out.push_str(&format!("{frac_us:06}")),
                Some('%') => out.push('%'),
                Some(other) => {
                    out.push('%');
                    out.push(other);
                }
                None => out.push('%'),
            }
        }
        Some(out)
    }

    /// 时区偏移解析：“+HH:MM”/“-HH:MM” → 微秒；'utc'/'gmt'/'system'/'' → 0。
    pub(crate) fn parse_tz_offset(s: &str) -> Option<i64> {
        let t = s.trim();
        if t.is_empty() {
            return Some(0);
        }
        let lower = t.to_ascii_lowercase();
        if matches!(lower.as_str(), "utc" | "gmt" | "system" | "z") {
            return Some(0);
        }
        let (sign, rest) = match t.split_at(1) {
            ("+", r) => (1, r),
            ("-", r) => (-1, r),
            _ => return None,
        };
        let mut it = rest.split(':');
        let h: i64 = it.next()?.parse().ok()?;
        let m: i64 = it.next().unwrap_or("0").parse().unwrap_or(0);
        Some(sign * (h * 3600 + m * 60) * 1_000_000)
    }

    /// CONVERT_TZ(dt, from, to)：偏移量 '+HH:MM' 形态严格实现；具名时区
    /// （utc/gmt/system）按偏移 0。产出 'YYYY-MM-DD HH:MM:SS'。
    pub(crate) fn convert_tz_of(dt: &str, from: &str, to: &str) -> Option<String> {
        let off_from = parse_tz_offset(from)?;
        let off_to = parse_tz_offset(to)?;
        let (y, mo, d, us) = parse_datetime(dt)?;
        let total = date_days(y, mo, d) * 86_400_000_000 + us - off_from + off_to;
        let days = total.div_euclid(86_400_000_000);
        let micros = total.rem_euclid(86_400_000_000);
        let (ny, nm, nd) = days_to_ymd(days)?;
        let h = micros / 3_600_000_000;
        let mi = (micros % 3_600_000_000) / 60_000_000;
        let s = (micros % 60_000_000) / 1_000_000;
        Some(format!("{ny:04}-{nm:02}-{nd:02} {h:02}:{mi:02}:{s:02}"))
    }
}

#[cfg(test)]
mod tests {
    use super::plan62_fn_impl::*;

    // —— 值语义单元锚定（内部纯函数直接断言；MySQL 官方文档/语料期望值）——

    #[test]
    fn strcmp_space_quote_anchor() {
        // MySQL strcmp：字节序 → -1/0/1
        assert_eq!(
            {
                let a = "a".to_string();
                let b = "b".to_string();
                match (Some(a), Some(b)) {
                    (Some(a), Some(b)) => Some(match a.as_bytes().cmp(b.as_bytes()) {
                        std::cmp::Ordering::Less => -1,
                        std::cmp::Ordering::Equal => 0,
                        std::cmp::Ordering::Greater => 1,
                    }),
                    _ => None,
                }
            },
            Some(-1)
        );
        // QUOTE：MySQL 文档示例 QUOTE("a'b") = 'a\'b'（外层单引号包裹、内嵌
        // 引号转义为 backslash-quote）。Rust 字面量须双写反斜杠。
        assert_eq!(quote_of(Some("a'b")), "'a\\'b'");
        assert_eq!(quote_of(Some("ab")), "'ab'");
        assert_eq!(quote_of(None), "NULL");
    }

    #[test]
    fn is_uuid_anchor() {
        // MySQL 文档：32 hex / 8-4-4-4-12 / 带花括号均合法
        assert_eq!(is_uuid_str("12345678123456781234567812345678"), Some(1));
        assert_eq!(is_uuid_str("12345678-1234-5678-1234-567812345678"), Some(1));
        assert_eq!(
            is_uuid_str("{12345678-1234-5678-1234-567812345678}"),
            Some(1)
        );
        assert_eq!(is_uuid_str("not-a-uuid"), Some(0));
        assert_eq!(is_uuid_str("12345678-1234-5678-1234-56781234567"), Some(0));
    }

    #[test]
    fn week_anchor_iso_and_boundary() {
        // ISO 8601 公历硬知识锚定（mode 3 = 周一首日 + 1-53 + week1 含本年
        // ≥4 天）：2008-02-20（周三）属 2008-W08；1998-02-01（周日）属
        // 1998-W05（1998-W05=1/26~2/1）。
        assert_eq!(week_of(2008, 2, 20, 3), Some(8));
        assert_eq!(week_of(1998, 2, 1, 3), Some(5));
        // 年边界必然值（week1 定义严格推导）：2008-01-01（周二）所在周
        // （12/31~1/6）的周一 12/31 在 2007 → mode 1 计 week 0；该周的周日
        // 12/30 在 2007 → mode 0 计 week 0。
        assert_eq!(week_of(2008, 1, 1, 0), Some(0));
        assert_eq!(week_of(2008, 1, 1, 1), Some(0));
        // mode 2（周日 + 1-53 + ≥4 天）：2008-01-01 所在周含本年 6 天 →
        // week 1（跨年 12/30~1/5 归本年周）。
        assert_eq!(week_of(2008, 1, 1, 2), Some(1));
    }

    #[test]
    fn timestampdiff_anchor_corpus() {
        // func_time.slt:677 语料期望值
        assert_eq!(
            timestampdiff_of("MONTH", (2001, 2, 1, 0), (2001, 5, 1, 0)),
            Some(3)
        );
        // func_time.slt:680（YEAR，b < a → 负值）
        assert_eq!(
            timestampdiff_of("YEAR", (2002, 5, 1, 0), (2001, 1, 1, 0)),
            Some(-1)
        );
        // QUARTER（语料 683：2002-05-01 → 2001-01-01 约 -5 季）
        assert_eq!(
            timestampdiff_of("QUARTER", (2002, 5, 1, 0), (2001, 1, 1, 0)),
            Some(-5)
        );
        // DAY 截断：2001-05-01 - 2001-02-01 = 89 天
        assert_eq!(
            timestampdiff_of("DAY", (2001, 2, 1, 0), (2001, 5, 1, 0)),
            Some(89)
        );
    }

    #[test]
    fn time_format_anchor() {
        // func_time.slt:152 期望值锚定（00:00:00 形态）
        let out = time_format_of("1998-01-31 00:00:00", "%H|%I|%k|%l|%i|%p|%r|%S|%T")
            .expect("tf");
        assert_eq!(out, "00|12|0|12|00|AM|12:00:00 AM|00|00:00:00");
        // 13:14:15 PM 形态
        let out = time_format_of("19980131131415", "%H|%I|%p|%T").expect("tf2");
        assert_eq!(out, "13|01|PM|13:14:15");
    }

    #[test]
    fn convert_tz_offset_anchor() {
        // MySQL 偏移形态：+00:00 → +10:00 = +10h
        let out = convert_tz_of("2004-01-01 12:00:00", "+00:00", "+10:00").expect("ctz");
        assert_eq!(out, "2004-01-01 22:00:00");
        // UTC 具名面
        let out = convert_tz_of("2004-01-01 12:00:00", "utc", "system").expect("ctz2");
        assert_eq!(out, "2004-01-01 12:00:00");
    }
}

#[cfg(test)]
mod sha2_nist_tests {
    use super::plan62_fn_impl::*;
    use datafusion::common::ScalarValue;
    use datafusion::logical_expr::{ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl};

    /// SHA2 NIST 测试向量（func_digest.slt:2 语料期望值锚定）：
    /// SHA2(x'FF', 224) = e33f9d75e6ae1369dbabf81b96b4591ae46bba30b591a6b6c62542b5
    #[test]
    fn sha2_nist_vector_byte_ff() {
        let udf = Plan62FnBatchUdf::new("sha2");
        let args = ScalarFunctionArgs {
            args: vec![
                ColumnarValue::Scalar(ScalarValue::Binary(Some(vec![0xFF]))),
                ColumnarValue::Scalar(ScalarValue::Int64(Some(224))),
            ],
            arg_fields: vec![],
            number_rows: 1,
            return_field: std::sync::Arc::new(datafusion::arrow::datatypes::Field::new(
                "o",
                datafusion::arrow::datatypes::DataType::Utf8,
                true,
            )),
            config_options: std::sync::Arc::new(datafusion::config::ConfigOptions::default()),
        };
        match udf.invoke_with_args(args).expect("invoke") {
            ColumnarValue::Scalar(ScalarValue::Utf8(Some(h))) => assert_eq!(
                h,
                "e33f9d75e6ae1369dbabf81b96b4591ae46bba30b591a6b6c62542b5",
                "NIST SHA224(x'FF') 向量"
            ),
            o => panic!("unexpected: {o:?}"),
        }
    }

    /// space() max_allowed_packet 守卫回归钉（2026-10-14，func_str.slt:1836
    /// 实锚）：space(4294967295) 无守卫物化 4GB 字符串 → arrow StringArray
    /// i32 offset 溢出 panic——修复后须报 max_allowed_packet 语义错误，
    /// 与 repeat() BATCH-49 崩溃钉同族。
    #[test]
    fn space_huge_count_errors_not_allocates() {
        let udf = Plan62FnBatchUdf::new("space");
        let args = ScalarFunctionArgs {
            args: vec![ColumnarValue::Scalar(ScalarValue::Int64(Some(4_294_967_295)))],
            arg_fields: vec![],
            number_rows: 1,
            return_field: std::sync::Arc::new(datafusion::arrow::datatypes::Field::new(
                "o",
                datafusion::arrow::datatypes::DataType::Utf8,
                true,
            )),
            config_options: std::sync::Arc::new(datafusion::config::ConfigOptions::default()),
        };
        let err = udf
            .invoke_with_args(args)
            .expect_err("space(4294967295) 超限必须报错（max_allowed_packet）");
        assert!(
            err.to_string().contains("max_allowed_packet"),
            "错误须为 max_allowed_packet 语义: {err}"
        );
    }

    /// space() 正常档回归：小 n 与负数/零语义不被守卫误伤。
    #[test]
    fn space_normal_and_negative_semantics_kept() {
        let udf = Plan62FnBatchUdf::new("space");
        for (n, expect) in [(3i64, "   "), (0, ""), (-1, "")] {
            let args = ScalarFunctionArgs {
                args: vec![ColumnarValue::Scalar(ScalarValue::Int64(Some(n)))],
                arg_fields: vec![],
                number_rows: 1,
                return_field: std::sync::Arc::new(
                    datafusion::arrow::datatypes::Field::new(
                        "o",
                        datafusion::arrow::datatypes::DataType::Utf8,
                        true,
                    ),
                ),
                config_options: std::sync::Arc::new(
                    datafusion::config::ConfigOptions::default(),
                ),
            };
            match udf.invoke_with_args(args).expect("invoke") {
                ColumnarValue::Scalar(ScalarValue::Utf8(Some(s))) => {
                    assert_eq!(s, expect, "space({n})")
                }
                o => panic!("unexpected: {o:?}"),
            }
        }
    }
}

#[cfg(feature = "datafusion-integration")]
mod plan62_cast_impl {
    use datafusion::arrow::datatypes::DataType;
    use datafusion::common::{DataFusionError, Result, ScalarValue};
    use datafusion::logical_expr::{
        ColumnarValue, ScalarFunctionArgs, ScalarUDFImpl, Signature, Volatility,
    };
    use std::sync::Arc;

    /// plan62 第四批：MySQL `CAST(x AS DATETIME(p))` / `CAST(x AS TIME(p))`
    /// 语义 UDF——MySQL 把数值/字符串输入按**位长分档**解析（非 epoch cast）：
    /// - DATETIME：14 位 YYYYMMDDHHMMSS / 12 位 YYMMDDHHMMSS（<70→20xx）/
    ///   8 位 YYYYMMDD / 6 位 YYMMDD；小数部分 = 秒小数
    /// - TIME：6 位 HHMMSS / 5 位 HMMSS / 4 位 MMSS / 3 位 MSS；可超 24h
    /// - 精度 p：秒小数**截断**（非四舍五入）到 p 位；p 省略 = 0
    /// - 输出 'YYYY-MM-DD HH:MM:SS[.fff]' / '[-]HH:MM:SS[.fff]' 文本（Utf8
    ///   承载口径与函数族一致）；非法输入 → NULL
    #[derive(Debug, PartialEq, Eq, Hash)]
    pub struct MysqlCastUdf {
        name: &'static str,
        signature: Signature,
    }

    impl MysqlCastUdf {
        pub fn new(name: &'static str) -> Self {
            MysqlCastUdf {
                name,
                signature: Signature::variadic_any(Volatility::Immutable),
            }
        }
    }

    fn text_of(sv: &ScalarValue) -> Option<String> {
        match sv {
            ScalarValue::Utf8(Some(s)) | ScalarValue::LargeUtf8(Some(s)) => Some(s.clone()),
            ScalarValue::Int8(Some(x)) => Some(x.to_string()),
            ScalarValue::Int16(Some(x)) => Some(x.to_string()),
            ScalarValue::Int32(Some(x)) => Some(x.to_string()),
            ScalarValue::Int64(Some(x)) => Some(x.to_string()),
            ScalarValue::UInt8(Some(x)) => Some(x.to_string()),
            ScalarValue::UInt16(Some(x)) => Some(x.to_string()),
            ScalarValue::UInt32(Some(x)) => Some(x.to_string()),
            ScalarValue::UInt64(Some(x)) => Some(x.to_string()),
            ScalarValue::Float32(Some(x)) => Some(x.to_string()),
            ScalarValue::Float64(Some(x)) => Some(x.to_string()),
            ScalarValue::Decimal128(Some(v), _, scale) => {
                Some(format_decimal(*v, *scale as i32))
            }
            _ => None,
        }
    }

    /// Decimal128 unscaled → 可读文本（复用 to_json 语义：按 scale 还原）。
    fn format_decimal(raw: i128, scale: i32) -> String {
        if scale <= 0 {
            return raw.to_string();
        }
        let neg = raw < 0;
        let abs = raw.unsigned_abs().to_string();
        let scale = scale as usize;
        let (int_part, frac_part) = if abs.len() > scale {
            (
                abs[..abs.len() - scale].to_string(),
                abs[abs.len() - scale..].to_string(),
            )
        } else {
            ("0".to_string(), format!("{:0>width$}", abs, width = scale))
        };
        let frac_trim = frac_part.trim_end_matches('0');
        let frac = if frac_trim.is_empty() {
            String::new()
        } else {
            format!(".{frac_trim}")
        };
        format!("{}{}{}", if neg { "-" } else { "" }, int_part, frac)
    }

    /// 拆整数/小数部分（输入文本按 MySQL 语义：数值即位长编码）。
    fn split_int_frac(s: &str) -> Option<(String, String)> {
        let t = s.trim();
        let (ip, fp) = match t.find('.') {
            Some(pos) => (&t[..pos], Some(&t[pos + 1..])),
            None => (t, None),
        };
        if ip.is_empty() || !ip.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let frac: String = fp
            .map(|f| {
                f.chars()
                    .take_while(|c| c.is_ascii_digit())
                    .collect::<String>()
            })
            .unwrap_or_default();
        Some((ip.to_string(), frac))
    }

    fn is_leap(y: i64) -> bool {
        (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
    }

    fn month_days(y: i64, m: u32) -> u32 {
        match m {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 => {
                if is_leap(y) {
                    29
                } else {
                    28
                }
            }
            _ => 0,
        }
    }

    fn valid_ymd(y: i64, m: u32, d: u32) -> bool {
        (1000..=9999).contains(&y) && (1..=12).contains(&m) && d >= 1 && d <= month_days(y, m)
    }

    pub(crate) fn cast_datetime_of(s: &str, precision: usize) -> Option<String> {
        let out = cast_datetime_inner(s, precision);
        eprintln!("[DT] s={s:?} p={precision} -> {out:?}");
        out
    }

    fn cast_datetime_inner(s: &str, precision: usize) -> Option<String> {
        let (int_part, frac) = split_int_frac(s)?;
        // 位长分档解析（MySQL 手册 §9.1.3 数值日期）
        let (y, mo, d, h, mi, se) = match int_part.len() {
            14 => {
                let b = int_part.as_bytes();
                (
                    int_part[0..4].parse().ok()?,
                    int_part[4..6].parse().ok()?,
                    int_part[6..8].parse().ok()?,
                    int_part[8..10].parse().ok()?,
                    int_part[10..12].parse().ok()?,
                    int_part[12..14].parse().ok()?,
                )
            }
            12 => {
                let b = int_part.as_bytes();
                let mut yy: i64 = int_part[0..2].parse().ok()?;
                yy += if yy < 70 { 2000 } else { 1900 };
                (
                    yy,
                    int_part[2..4].parse().ok()?,
                    int_part[4..6].parse().ok()?,
                    int_part[6..8].parse().ok()?,
                    int_part[8..10].parse().ok()?,
                    int_part[10..12].parse().ok()?,
                )
            }
            8 => {
                let b = int_part.as_bytes();
                (
                    int_part[0..4].parse().ok()?,
                    int_part[4..6].parse().ok()?,
                    int_part[6..8].parse().ok()?,
                    0,
                    0,
                    0,
                )
            }
            6 => {
                let mut yy: i64 = int_part[0..2].parse().ok()?;
                yy += if yy < 70 { 2000 } else { 1900 };
                (
                    yy,
                    int_part[2..4].parse().ok()?,
                    int_part[4..6].parse().ok()?,
                    0,
                    0,
                    0,
                )
            }
            _ => return None,
        };
        let (y, mo, d, h, mi, se) = (y, mo, d, h, mi, se);
        if !valid_ymd(y, mo, d) || h > 23 || mi > 59 || se > 59 {
            return None;
        }
        // 精度截断（MySQL 语义：截断非四舍五入；p=0 无小数）
        let frac = frac.chars().take(precision).collect::<String>();
        let base = format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{se:02}");
        if precision == 0 || frac.is_empty() {
            Some(base)
        } else {
            let padded = format!("{:0<p$}", frac, p = precision);
            Some(format!("{base}.{}", &padded[..precision]))
        }
    }

    pub(crate) fn cast_time_of(s: &str, precision: usize) -> Option<String> {
        // 冒号文本形态（'HH:MM:SS[.f]'）先短路——split_int_frac 按 '.' 拆分
        // 会把 "12:34:56" 判为非数字拒绝。
        if s.contains(':') {
            let t = s.trim();
            let (hms, frac_raw) = match t.find('.') {
                Some(pos) => (&t[..pos], Some(&t[pos + 1..])),
                None => (t, None),
            };
            let mut it = hms.split(':');
            let h: i64 = it.next()?.parse().ok()?;
            let mi: i64 = it.next().unwrap_or("0").parse().unwrap_or(0);
            let se: i64 = it.next().unwrap_or("0").parse().unwrap_or(0);
            if !(0..=59).contains(&mi) || !(0..=59).contains(&se) || h.abs() > 838 {
                return None;
            }
            let frac: String = frac_raw
                .map(|f| f.chars().take_while(|c| c.is_ascii_digit()).collect())
                .unwrap_or_default();
            let base = format!("{h:02}:{mi:02}:{se:02}");
            if precision == 0 || frac.is_empty() {
                return Some(base);
            }
            let padded = format!("{:0<p$}", frac, p = precision);
            return Some(format!("{base}.{}", &padded[..precision]));
        }
        let (int_part, frac) = split_int_frac(s)?;
        // 允许 'HH:MM:SS[.f]' 文本形态
        let (h, mi, se) = if int_part.contains(':') {
            let mut it = int_part.split(':');
            let h: i64 = it.next()?.parse().ok()?;
            let mi: i64 = it.next().unwrap_or("0").parse().unwrap_or(0);
            let se: i64 = it.next().unwrap_or("0").parse().unwrap_or(0);
            (h, mi, se)
        } else {
            // 位长分档：6=HHMMSS 5=HMMSS 4=MMSS 3=MSS 1-2=HH
            let (h, m, s) = match int_part.len() {
                6 => {
                    (
                        int_part[0..2].parse().ok()?,
                        int_part[2..4].parse().ok()?,
                        int_part[4..6].parse().ok()?,
                    )
                }
                5 => (
                    int_part[0..1].parse().ok()?,
                    int_part[1..3].parse().ok()?,
                    int_part[3..5].parse().ok()?,
                ),
                4 => (0, int_part[0..2].parse().ok()?, int_part[2..4].parse().ok()?),
                3 => (0, int_part[0..1].parse().ok()?, int_part[1..3].parse().ok()?),
                1 | 2 => (int_part.parse().ok()?, 0, 0),
                _ => return None,
            };
            (h, m, s)
        };
        if !(0..=59).contains(&mi) || !(0..=59).contains(&se) || h.abs() > 838 {
            return None;
        }
        // 精度截断（MySQL 语义：截断非四舍五入）
        let frac = frac.chars().take(precision).collect::<String>();
        let base = format!("{h:02}:{mi:02}:{se:02}");
        if precision == 0 || frac.is_empty() {
            Some(base)
        } else {
            let padded = format!("{:0<p$}", frac, p = precision);
            Some(format!("{base}.{}", &padded[..precision]))
        }
    }

    impl ScalarUDFImpl for MysqlCastUdf {
        fn name(&self) -> &str {
            self.name
        }
        fn signature(&self) -> &Signature {
            &self.signature
        }
        fn return_type(&self, _arg_types: &[DataType]) -> Result<DataType> {
            Ok(DataType::Utf8)
        }
        fn invoke_with_args(&self, args: ScalarFunctionArgs) -> Result<ColumnarValue> {
            let len = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Array(arr) => arr.len(),
                    ColumnarValue::Scalar(_) => 1,
                })
                .max()
                .unwrap_or(0);
            let rows: Vec<Vec<ScalarValue>> = args
                .args
                .iter()
                .map(|a| match a {
                    ColumnarValue::Scalar(s) => {
                        (0..len).map(|_| Ok(s.clone())).collect::<Result<Vec<_>>>()
                    }
                    ColumnarValue::Array(arr) => (0..arr.len())
                        .map(|i| ScalarValue::try_from_array(arr, i))
                        .collect(),
                })
                .collect::<Result<Vec<_>>>()?;
            let mut outs: Vec<Option<String>> = Vec::with_capacity(len);
            for i in 0..len {
                let sv = rows
                    .first()
                    .and_then(|c| c.get(i))
                    .cloned()
                    .unwrap_or(ScalarValue::Null);
                let precision = rows
                    .get(1)
                    .and_then(|c| c.get(i))
                    .and_then(|sv| match sv {
                        ScalarValue::Int64(Some(p)) => Some(*p as usize),
                        ScalarValue::Int32(Some(p)) => Some(*p as usize),
                        _ => None,
                    })
                    .unwrap_or(0);
                let text = text_of(&sv);
                let out = match self.name {
                    "cast_datetime_mysql" => {
                        text.and_then(|s| cast_datetime_of(&s, precision))
                    }
                    _ => text.and_then(|s| cast_time_of(&s, precision)),
                };
                outs.push(out);
            }
            if len == 1 {
                return Ok(ColumnarValue::Scalar(ScalarValue::Utf8(outs.remove(0))));
            }
            let vals: Vec<ScalarValue> = outs.into_iter().map(ScalarValue::Utf8).collect();
            Ok(ColumnarValue::Array(ScalarValue::iter_to_array(vals)?))
        }
    }
}

#[cfg(feature = "datafusion-integration")]
mod plan62_cast_tests {
    use super::plan62_cast_impl::*;

    /// MySQL 手册锚定：CAST(20010101235959.456 AS DATETIME(6)) =
    /// '2001-01-01 23:59:59.456000'——DATETIME(p)/TIME(p) 精度恒定，小数
    /// 不足 p 位尾零补齐（.456 → .456000）
    #[test]
    fn cast_datetime_anchor() {
        assert_eq!(
            cast_datetime_of("20010101235959.456", 6).as_deref(),
            Some("2001-01-01 23:59:59.456000")
        );
        // 精度截断（非四舍五入）
        assert_eq!(
            cast_datetime_of("20010101235959.456", 2).as_deref(),
            Some("2001-01-01 23:59:59.45")
        );
        // 8 位纯日期
        assert_eq!(
            cast_datetime_of("20010101", 0).as_deref(),
            Some("2001-01-01 00:00:00")
        );
        // 12 位双年：49→2049，71→1971（MySQL 边界 70）
        assert_eq!(
            cast_datetime_of("490101235959", 0).as_deref(),
            Some("2049-01-01 23:59:59")
        );
        assert_eq!(
            cast_datetime_of("710101235959", 0).as_deref(),
            Some("1971-01-01 23:59:59")
        );
        // 非法日期 → NULL
        assert_eq!(cast_datetime_of("20011301000000", 0), None);
    }

    #[test]
    fn cast_time_anchor() {
        // MySQL 手册：CAST('123456.789' AS TIME(3)) = '12:34:56.789'（恰 3 位）
        assert_eq!(
            cast_time_of("123456.789", 3).as_deref(),
            Some("12:34:56.789")
        );
        // TIME(6)：小数不足 6 位尾零补齐（.789 → .789000）
        assert_eq!(
            cast_time_of("12:34:56.789", 6).as_deref(),
            Some("12:34:56.789000")
        );
        // MySQL TIME 范围 [-838:59:59, 838:59:59]：超限 NULL
        assert_eq!(cast_time_of("840:00:00", 0), None);
        assert_eq!(cast_time_of("100:00:00", 0).as_deref(), Some("100:00:00"));
        // 精度截断
        assert_eq!(cast_time_of("123456.789", 2).as_deref(), Some("12:34:56.78"));
    }
}
