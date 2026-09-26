use super::*;

pub(crate) fn build_csv_mem_table(
    paths: &[String],
    params: &[(String, String)],
) -> Result<Arc<dyn TableProvider>> {
    use datafusion::arrow::csv::reader::Format;

    let get = |k: &str| -> Option<String> {
        params
            .iter()
            .find(|(pk, _)| pk.eq_ignore_ascii_case(k))
            .map(|(_, v)| v.clone())
    };
    let raw_delim = get("delimiter")
        .or_else(|| get("delim"))
        .or_else(|| get("sep"));
    let delim_explicit = raw_delim.as_deref().and_then(unescape_char);

    // glob 展开（保持传入顺序；`*`/`?` 通配）
    let mut files: Vec<String> = Vec::new();
    for p in paths {
        if p.contains('*') || p.contains('?') {
            let mut expanded = expand_glob(p);
            expanded.sort();
            files.extend(expanded);
        } else {
            files.push(p.clone());
        }
    }
    if files.is_empty() {
        return plan_err!("read_csv: no files matched {paths:?}");
    }

    // 首文件定 delimiter/header/schema（DuckDB files_to_sniff=1 语义：
    // 多文件统一按首文件嗅探结果与 schema 读取）
    let first_content = read_csv_file(&files[0])?;

    // skip 选项（big_header 语料实锤）：跳过前 N 物理行（DuckDB COPY FROM
    // SKIP 语义：读数据前跳过，先于一切嗅探）
    let first_content = match get("skip").and_then(|s| s.trim().parse::<usize>().ok()) {
        Some(n) if n > 0 => {
            let all: Vec<&str> = first_content.lines().collect();
            let rest: Vec<&str> = if n >= all.len() {
                Vec::new()
            } else {
                all[n..].to_vec()
            };
            let mut s = rest.join("\n");
            if first_content.ends_with('\n') {
                s.push('\n');
            }
            s
        }
        _ => first_content,
    };

    // 显式参数优先；无显式时按 DuckDB auto-detect 语义嗅探（',' 默认兜底）
    // 多字节 ASCII 分隔符（DuckDB delim 1-4 字节语义，multidelimiter 语料）：
    // 整条 UDTF 链的分隔符是单字节——先把内容中**非引号内**的 delim 替换为
    // 哨兵 ，此后嗅探/切分/arrow Format 全链按  走。数据自身含
    //  或 delim 非 ASCII（>4 字节）→ 放弃，回退嗅探。
    let delimiter_default = sniff_delimiter(&first_content);
    // 多字节 ASCII delim（1-4 字节，DuckDB 语义）：哨兵归一化后全链单字节
    let multi_delim_raw: Option<&str> = match raw_delim.as_deref() {
        Some(rd) if rd.len() > 1 && rd.len() <= 4 && rd.is_ascii() => Some(rd),
        _ => None,
    };
    let (first_content, delimiter) = match multi_delim_raw {
        Some(rd) => match normalize_multibyte_delim(&first_content, rd, b'"') {
            Some(norm) => (norm, MULTI_DELIM_SENTINEL),
            None => (first_content, delimiter_default),
        },
        None => (first_content, delim_explicit.unwrap_or(delimiter_default)),
    };

    // quote 策略：显式参数优先；无显式时做**引号可信度**检测——字段中间裸
    // 引号（test_auto_5250 wiki 转储实锤：DuckDB 宽容写出 `0\t"` 形态，
    // arrow 严格 RFC 解析把 `"` 当字段包裹 → 跨行吞行丢 27 行）→ 降级
    // no-quote 解析（引号全当数据，逐物理行切分，与 DuckDB 宽容读对齐）。
    let quote_explicit = get("quote").as_deref().and_then(unescape_char);
    let quote_char = match quote_explicit {
        Some(q) => q,
        None => {
            if has_untrustworthy_quotes(&first_content, delimiter) {
                NO_QUOTE_BYTE
            } else {
                b'"'
            }
        }
    };

    // DuckDB auto sniffer 的 skip 行语义（skip_row / multiple_skip_row 语料
    // 实锤）：与主流列数不符的行（如首行注释 "some notes..."）剥离——
    // arrow 对列数不齐行直接 UnequalLengths 报错。合法文件所有逻辑行列数
    // 相同（引号感知切行）→ 零扰动。必须在 header 嗅探**之前**（干扰行
    // 字段数不齐会让首/次行比较误判 header=false，header_detection 34/46
    // 实锤：干扰行进了数据、真 header 行当列名）。
    let first_content = normalize_to_dominant_rows(&first_content, delimiter, quote_char);

    // header 判定：DuckDB read_csv(_auto) 嗅探——首行全字段非数值且次行有数值
    // → 首行是 header。显式 header 参数覆盖嗅探（在 normalize 后的干净内容上嗅）。
    let auto_detect_off = get("auto_detect")
        .map(|v| v.trim() == "0" || v.trim().eq_ignore_ascii_case("false"))
        .unwrap_or(false);
    let header = match get("header").as_deref().map(|v| v.trim().to_ascii_lowercase()) {
        Some(ref v) if v == "0" || v == "false" => false,
        Some(ref v) if v == "1" || v == "true" => true,
        // auto_detect=false（DuckDB COPY FROM AUTO_DETECT FALSE / read_csv
        // 同名参数）：不嗅探 header——按数据行读（abac 语料：单行数据被
        // header 嗅探吃掉 → 0 行）。显式 header 仍优先生效。
        _ if auto_detect_off => false,
        _ => sniff_header(&first_content, delimiter),
    };
    let mut fmt = <Format as Default>::default()
        .with_delimiter(delimiter)
        .with_header(header)
        .with_quote(quote_char);
    // nullstr 选项（DuckDB NULL 'str' / COPY FROM NULL 'str' 透传）：
    // 匹配字段值 → null（copy_null 语料实锤）
    let null_regex = get("null")
        .filter(|s| !s.is_empty())
        .map(|null_str| {
            let pattern = format!("^{}$", regex::escape(&null_str));
            regex::Regex::new(&pattern).map_err(|e| {
                datafusion::common::DataFusionError::Execution(format!(
                    "read_csv: bad null pattern {null_str:?}: {e}"
                ))
            })
        })
        .transpose()?;
    if let Some(re) = &null_regex {
        fmt = fmt.with_null_regex(re.clone());
    }

    // decimal_separator 选项（double_trouble 语料实锤）：欧洲小数逗号
    // `123,000` + decimal_separator=',' → 数值。必须在类型嗅探前重写
    // dXddd→d.ddd（X=separator；仅主流列数行中单字段整体匹配 \d+[sep]\d+
    // 的字段，非数值文本零扰动）
    let first_content = match get("decimal_separator").filter(|s| !s.is_empty()) {
        Some(sep) => {
            let sep_char = sep.chars().next().unwrap_or(',');
            if sep_char == '.' {
                first_content
            } else {
                rewrite_decimal_separator(&first_content, delimiter, quote_char, sep_char)
            }
        }
        None => first_content,
    };

    // 引号内换行折叠（14177 语料实锤）：arrow csv reader 按字节 chunk 解析，
    // 多行字段跨 chunk 边界丢行（5 记录读出 3）。引号可信且存在引号内换行
    //（逻辑行数 < 物理行数）→ 折叠为占位符，读出后还原（见 rebuild_batches）。
    let fold_newlines = quote_char != NO_QUOTE_BYTE
        && logical_lines(&first_content, delimiter, quote_char).len()
            < first_content.lines().count();
    let first_content = if fold_newlines {
        fold_quoted_newlines(&first_content, delimiter, quote_char)
    } else {
        first_content
    };

    let schema = fmt
        .infer_schema(std::io::Cursor::new(first_content.as_bytes()), None)
        .map_err(|e| {
            datafusion::common::DataFusionError::Execution(format!(
                "read_csv: schema infer failed: {e}"
            ))
        })?
        .0;
    // 无 header 自动列名对齐 DuckDB：column0/column1/...（arrow infer 生成
    // column_1 起 1 基——header_detection 语料实锤：SELECT column0 全 NULL）；
    // 编号按列数补零（13 列 → column00..column12，3 列 → column0——
    // unnamed_columns / missing_many_col 语料实锤，宽度 = (列数-1) 的位数）。
    // 有 header 时做 DuckDB header completion：空列名补 column{位置}（同宽度
    // 补零，missing_header_col 实锤），重复列名追加 _1、冲突级联 a_1_1
    //（duplicate_header_col / duplicate_header_collision 实锤）——DF 对重复
    // 列名直接 Schema error 拒绝 CTAS。
    let zero_width = schema.fields().len().saturating_sub(1).to_string().len();
    // 前导零降型（leading_zeros_autodetect 语料实锤）：Int64 列采样含前导零
    // 值（`030151360`/`03`）→ DuckDB 类型候选保 VARCHAR（前导零是语义），
    // arrow infer 推 BIGINT 丢零 → 该列改 Utf8 读原样字符串。
    let schema = demote_leading_zero_columns(schema, &first_content, delimiter, quote_char, header);
    let normalize_names = get("normalize_names")
        .map(|v| v.eq_ignore_ascii_case("true") || v == "1")
        .unwrap_or(false);
    let schema = if header {
        let schema = if normalize_names {
            let fields: Vec<_> = schema
                .fields()
                .iter()
                .map(|f| {
                    f.as_ref()
                        .clone()
                        .with_name(normalize_column_name(f.name()))
                })
                .collect();
            datafusion::arrow::datatypes::Schema::new_with_metadata(
                fields,
                schema.metadata().clone(),
            )
        } else {
            schema
        };
        complete_header_names(schema, zero_width)
    } else {
        let renamed: Vec<_> = schema
            .fields()
            .iter()
            .enumerate()
            .map(|(i, f)| {
                f.as_ref()
                    .clone()
                    .with_name(format!("column{:0w$}", i, w = zero_width))
            })
            .collect();
        datafusion::arrow::datatypes::Schema::new_with_metadata(
            renamed,
            schema.metadata().clone(),
        )
    };
    // Null 类型列提升 Utf8（null_comparison 语料实锤）：首数据行 `42,""` 的
    // 引号空字段让 arrow infer 把列推成 Null 类型——Null 列 reader 产出 0 行。
    // 统一提升 Utf8 走字符串路径。
    let schema = {
        let needs = schema
            .fields()
            .iter()
            .any(|f| f.data_type() == &datafusion::arrow::datatypes::DataType::Null);
        if needs {
            let fields: Vec<_> = schema
                .fields()
                .iter()
                .map(|f| {
                    if f.data_type() == &datafusion::arrow::datatypes::DataType::Null {
                        f.as_ref()
                            .clone()
                            .with_data_type(datafusion::arrow::datatypes::DataType::Utf8)
                    } else {
                        f.as_ref().clone()
                    }
                })
                .collect();
            datafusion::arrow::datatypes::Schema::new_with_metadata(
                fields,
                schema.metadata().clone(),
            )
        } else {
            schema
        }
    };
    // raw_schema：Utf8 形态（arrow reader parse 用——美式日期等自定义格式
    // arrow parser 不认，时间列提升走读后值级重建）；mem_schema：提升后
    //（Time64(us)/Date32/Timestamp(us)）
    // columns 显式类型选项（test_decimal 语料实锤）：`columns={'col_a':'DECIMAL'}`
    // → 指定列类型覆盖嗅探（DuckDB 显式列定义；DECIMAL 无 scale 默认 (18,3)）。
    // 指定 Decimal 的列并入 decimal_promote（reader 降 Utf8 + 读后值级精确重建）
    let schema = apply_columns_option(schema, params);
    // auto_type_candidates（double_sniffer 语料实锤）：显式候选集限制类型
    // 推断域——['FLOAT'] → 数值列固定 Float32（decimal 嗅探禁用）；
    // ['DECIMAL'] → 数值列固定 Decimal(18,3)；['NULL'] → 全列 VARCHAR。
    // percent 通道传入（['FLOAT'] 形态）。
    let type_candidates: Option<Vec<String>> = params
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("auto_type_candidates"))
        .map(|(_, v)| {
            v.trim()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .split(',')
                .map(|s| s.trim().trim_matches('\'').trim().to_ascii_uppercase())
                .filter(|s| !s.is_empty())
                .collect()
        });
    // DuckDB 默认 auto_type_candidates 不含 DECIMAL（test_type_candidates 语料
    // 实锤：`1.1` → DOUBLE 而非 DECIMAL(18,1)）——自动 decimal 嗅探只在显式
    // 候选集含 DECIMAL 时启用；columns={'a':'DECIMAL'} 显式列型走下方 schema
    // 并入，不受此限。
    let mut decimal_promote: Vec<(usize, u8)> = Vec::new();
    if let Some(cands) = &type_candidates {
        if cands.iter().any(|c| c.contains("DECIMAL")) {
            decimal_promote =
                detect_decimal_columns(&first_content, delimiter, quote_char, header, &schema);
        }
    }
    for (i, f) in schema.fields().iter().enumerate() {
        if let datafusion::arrow::datatypes::DataType::Decimal128(_, s) = f.data_type() {
            if *s > 0 && !decimal_promote.iter().any(|(pi, ps)| *pi == i && *ps == *s as u8) {
                decimal_promote.push((i, *s as u8));
            }
        }
    }
    // 候选域约束（test_type_candidates:45/55/66 实锤）：显式候选集之外的嗅探
    // 类型一律降 VARCHAR（DuckDB fallback 列表强制含 VARCHAR）——['BIGINT']
    // 时 `1.1` 列不可用 DOUBLE → VARCHAR；['VARCHAR'] 时全列 VARCHAR。
    // FLOAT 候选视为同时允许整数/双精度源类型（下方统一转 Float32）。
    let mut schema = schema;
    if let Some(cands) = &type_candidates {
        let has = |t: &str| cands.iter().any(|c| c == t);
        let has_float = has("FLOAT");
        let allowed = |dt: &datafusion::arrow::datatypes::DataType| -> bool {
            match dt {
                datafusion::arrow::datatypes::DataType::Int64 => has("BIGINT") || has_float,
                datafusion::arrow::datatypes::DataType::Int32 => has("INTEGER") || has_float,
                datafusion::arrow::datatypes::DataType::Float64 => has("DOUBLE") || has_float,
                datafusion::arrow::datatypes::DataType::Float32 => has_float,
                datafusion::arrow::datatypes::DataType::Boolean => has("BOOLEAN"),
                datafusion::arrow::datatypes::DataType::Date32 => has("DATE"),
                datafusion::arrow::datatypes::DataType::Time64(_) => has("TIME"),
                datafusion::arrow::datatypes::DataType::Timestamp(_, _) => has("TIMESTAMP"),
                datafusion::arrow::datatypes::DataType::Decimal128(_, _) => has("DECIMAL"),
                _ => true,
            }
        };
        let fields: Vec<_> = schema
            .fields()
            .iter()
            .map(|f| {
                if allowed(f.data_type()) {
                    f.as_ref().clone()
                } else {
                    f.as_ref()
                        .clone()
                        .with_data_type(datafusion::arrow::datatypes::DataType::Utf8)
                }
            })
            .collect();
        schema = datafusion::arrow::datatypes::Schema::new_with_metadata(
            fields,
            schema.metadata().clone(),
        );
    }
    // FLOAT 候选：全数值列改 Float32（typeof FLOAT，double_sniffer 对拍）
    if let Some(cands) = &type_candidates {
        if cands.iter().any(|c| *c == "FLOAT") {
            let fields: Vec<_> = schema
                .fields()
                .iter()
                .map(|f| {
                    if matches!(
                        f.data_type(),
                        datafusion::arrow::datatypes::DataType::Float64
                            | datafusion::arrow::datatypes::DataType::Int64
                            | datafusion::arrow::datatypes::DataType::Int32
                    ) {
                        f.as_ref()
                            .clone()
                            .with_data_type(datafusion::arrow::datatypes::DataType::Float32)
                    } else {
                        f.as_ref().clone()
                    }
                })
                .collect();
            schema = datafusion::arrow::datatypes::Schema::new_with_metadata(
                fields,
                schema.metadata().clone(),
            );
        }
    }
    // decimal 列 reader 降 Utf8 读（Float64 parse 丢小数尾精度——decimal 语义
    // 必须保文本），读后重建 Decimal128
    if !decimal_promote.is_empty() {
        let fields: Vec<_> = schema
            .fields()
            .iter()
            .enumerate()
            .map(|(i, f)| {
                if decimal_promote.iter().any(|(pi, _)| *pi == i) {
                    f.as_ref()
                        .clone()
                        .with_data_type(datafusion::arrow::datatypes::DataType::Utf8)
                } else {
                    f.as_ref().clone()
                }
            })
            .collect();
        let schema = datafusion::arrow::datatypes::Schema::new_with_metadata(
            fields,
            schema.metadata().clone(),
        );
    }
    let raw_schema = Arc::new(schema.clone());
    let mut temporal_promote =
        detect_temporal_columns(&first_content, delimiter, quote_char, header, &schema);

    // dateformat（test_date 语料实锤）：显式日期格式取代自动嗅探——给定后对
    // 全部 Utf8 列采样，值按格式可解析（DuckDB strptime 允许尾随垃圾，近似为
    // 取首个逗号前的前缀）→ Date32。timestampformat 同理 → Timestamp(us)。
    // 自定义格式列走独立值级重建，不进 TemporalKind 枚举（DateFmt 为 Copy
    // 枚举，塞 String 牵连过广）。
    let custom_date_fmt = get("dateformat")
        .map(|v| v.trim().trim_matches('\'').to_string())
        .filter(|s| !s.is_empty());
    let custom_ts_fmt = get("timestampformat")
        .map(|v| v.trim().trim_matches('\'').to_string())
        .filter(|s| !s.is_empty());
    let mut custom_date_cols: Vec<(usize, String)> = Vec::new();
    let mut custom_ts_cols: Vec<(usize, String)> = Vec::new();
    if custom_date_fmt.is_some() || custom_ts_fmt.is_some() {
        // 显式格式接管：自动时间嗅探停用
        temporal_promote = Vec::new();
        if let Some(fmt) = custom_date_fmt.as_deref() {
            custom_date_cols = detect_custom_format_columns(
                &first_content,
                delimiter,
                quote_char,
                header,
                &schema,
                fmt,
            );
        }
        if let Some(fmt) = custom_ts_fmt.as_deref() {
            custom_ts_cols = detect_custom_format_columns(
                &first_content,
                delimiter,
                quote_char,
                header,
                &schema,
                fmt,
            );
        }
    }

    // （union_schema 构建在下方——union 路径与时间列提升互斥：promote 采样
    // 基于首文件列序，union 并集列序不保证与之对齐，保守禁用）

    // 多文件 union_by_name（2026-09-15）：header=true 且各文件列名集合不一致
    // 时，按**首现序**取列名并集，缺列补 null（DuckDB union_by_name 语义）。
    // 集合一致的多文件保持原有 perm 重排路径。
    let union_schema: Option<Arc<datafusion::arrow::datatypes::Schema>> = if files.len() > 1 && header {
        let mut seq: Vec<String> = Vec::new();
        let mut first: Option<Vec<String>> = None;
        let mut all_same = true;
        // 列名 → 各文件推断类型（union_by_name 类型合并用：不能统一拍 Utf8——
        // sum(j) 对全数值列并成 String 会 signature 失配，readahead 语料实锤）
        let mut col_types: std::collections::HashMap<String, Vec<datafusion::arrow::datatypes::DataType>> =
            std::collections::HashMap::new();
        for f in &files {
            let c = if *f == files[0] {
                first_content.clone()
            } else {
                read_csv_file(f)?
            };
            let (fs, _) = fmt
                .infer_schema(std::io::Cursor::new(c.as_bytes()), None)
                .map_err(|e| {
                    datafusion::common::DataFusionError::Execution(format!(
                        "read_csv: schema infer failed for {f}: {e}"
                    ))
                })?;
            let names: Vec<String> = fs.fields().iter().map(|fl| fl.name().clone()).collect();
            for (fl, n) in fs.fields().iter().zip(names.iter()) {
                col_types.entry(n.clone()).or_default().push(fl.data_type().clone());
            }
            match &first {
                None => first = Some(names.clone()),
                Some(f0) => {
                    if names != *f0 {
                        all_same = false;
                    }
                }
            }
            for n in names {
                if !seq.contains(&n) {
                    seq.push(n);
                }
            }
        }
        match (all_same, first) {
            (false, Some(_)) => {
                let fields: Vec<_> = seq
                    .iter()
                    .map(|n| {
                        // 类型合并：同列各文件类型一致 → 该类型；出现分歧 →
                        // 保守 Utf8（跨类型文件并集，值以字符串读出最稳）
                        let ty = {
                            let ts = col_types.get(n).map(|v| v.as_slice()).unwrap_or(&[]);
                            if !ts.is_empty() && ts.iter().all(|t| *t == ts[0]) {
                                ts[0].clone()
                            } else {
                                datafusion::arrow::datatypes::DataType::Utf8
                            }
                        };
                        datafusion::arrow::datatypes::Field::new(n.clone(), ty, true)
                    })
                    .collect();
                Some(Arc::new(datafusion::arrow::datatypes::Schema::new_with_metadata(
                    fields,
                    std::collections::HashMap::new(),
                )))
            }
            _ => None,
        }
    } else {
        None
    };

    // mem_schema：union 路径用并集 Utf8 schema；否则首文件 schema + 时间提升
    let mem_schema: Arc<datafusion::arrow::datatypes::Schema> = match &union_schema {
        Some(us) => {
            temporal_promote = Vec::new();
            decimal_promote = Vec::new();
            Arc::clone(us)
        }
        None => {
            let with_decimal = apply_decimal_promotion(schema, &decimal_promote);
            let with_temporal = apply_temporal_promotion(with_decimal, &temporal_promote);
            if custom_date_cols.is_empty() && custom_ts_cols.is_empty() {
                Arc::new(with_temporal)
            } else {
                let fields: Vec<_> = with_temporal
                    .fields()
                    .iter()
                    .enumerate()
                    .map(|(i, f)| {
                        if custom_date_cols.iter().any(|(ci, _)| *ci == i) {
                            f.as_ref().clone()
                                .with_data_type(datafusion::arrow::datatypes::DataType::Date32)
                        } else if custom_ts_cols.iter().any(|(ci, _)| *ci == i) {
                            f.as_ref().clone().with_data_type(
                                datafusion::arrow::datatypes::DataType::Timestamp(
                                    datafusion::arrow::datatypes::TimeUnit::Microsecond,
                                    None,
                                ),
                            )
                        } else {
                            f.as_ref().clone()
                        }
                    })
                    .collect();
                datafusion::arrow::datatypes::Schema::new_with_metadata(
                    fields,
                    with_temporal.metadata().clone(),
                )
                .into()
            }
        }
    };

    // 逐文件按统一 schema 解析（多文件时每文件各自的 header 行独立跳过；
    // 语料文件为自产小文件，全量读进 MemTable 内存量级可接受）。
    // arrow-csv 59：Format::build_reader 已私有化——公开路径是 ReaderBuilder
    // （schema 已由上一步 infer 出，delimiter/header 同参数传入）。
    use datafusion::arrow::csv::ReaderBuilder;
    let mut all_batches = Vec::new();
    for (fi, f) in files.iter().enumerate() {
        let content = if fi == 0 {
            first_content.clone()
        } else {
            let c = read_csv_file(f)?;
            // 多字节分隔符哨兵归一化（首文件已在 header/delimiter 判定处
            // 处理；后续文件同款——归一化失败按原文读，切分会自然失败报错）
            let c = match multi_delim_raw {
                Some(rd) => {
                    normalize_multibyte_delim(&c, rd, b'"').unwrap_or(c)
                }
                None => c,
            };
            let c = normalize_to_dominant_rows(&c, delimiter, quote_char);
            if fold_newlines {
                fold_quoted_newlines(&c, delimiter, quote_char)
            } else {
                c
            }
        };
        // 列序对齐（glob_reorder 语料实锤）：多文件各文件 header 列序可不同
        //（f1 `a,b` / f2 `b,a`）——按列名重排到统一 schema；header=false 无列
        // 名，按位置读；union 场景按文件自 header 读后投影到并集 schema。
        let mut file_schema: std::sync::Arc<datafusion::arrow::datatypes::Schema> =
            Arc::clone(&raw_schema);
        let mut perm: Option<Vec<usize>> = None;
        let union_read = union_schema.is_some();
        if union_read {
            // union 路径：文件按自身 header 推断读（批后投影到并集）
        } else if header && fi > 0 {
            let (fs, _) = fmt
                .infer_schema(std::io::Cursor::new(content.as_bytes()), None)
                .map_err(|e| {
                    datafusion::common::DataFusionError::Execution(format!(
                        "read_csv: schema infer failed for {f}: {e}"
                    ))
                })?;
            let names: Vec<&str> = fs.fields().iter().map(|fl| fl.name().as_str()).collect();
            let want: Vec<&str> =
                raw_schema.fields().iter().map(|fl| fl.name().as_str()).collect();
            if names != want {
                if names.len() == want.len() && names.iter().all(|n| want.contains(n)) {
                    // want 顺序下，各列在文件中的位置
                    perm = Some(
                        want.iter()
                            .map(|w| names.iter().position(|n| n == w).unwrap())
                            .collect(),
                    );
                    file_schema = Arc::new(fs);
                } else {
                    return plan_err!(
                        "read_csv: schema mismatch in {f}: {names:?} vs {want:?}"
                    );
                }
            }
        }
        let builder_target: Arc<datafusion::arrow::datatypes::Schema> = if union_read {
            let (fs, _) = fmt
                .infer_schema(std::io::Cursor::new(content.as_bytes()), None)
                .map_err(|e| {
                    datafusion::common::DataFusionError::Execution(format!(
                        "read_csv: schema infer failed for {f}: {e}"
                    ))
                })?;
            Arc::new(fs)
        } else {
            Arc::clone(&file_schema)
        };
        let builder = ReaderBuilder::new(builder_target)
            .with_delimiter(delimiter)
            .with_quote(quote_char)
            .with_header(header);
        let builder = match &null_regex {
            Some(re) => builder.with_null_regex(re.clone()),
            None => builder,
        };
        let reader = builder
            .build(std::io::Cursor::new(content.as_bytes()))
            .map_err(|e| {
                datafusion::common::DataFusionError::Execution(format!(
                    "read_csv: reader build failed for {f}: {e}"
                ))
            })?;
        let mut batches = reader
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| {
                datafusion::common::DataFusionError::Execution(format!(
                    "read_csv: csv parse failed for {f}: {e}"
                ))
            })?;
        if fold_newlines {
            batches = batches
                .into_iter()
                .map(rebuild_batch_unfold_newlines)
                .collect::<Result<Vec<_>>>()?;
        }
        if let Some(us) = &union_schema {
            use datafusion::arrow::array::{new_null_array, Array as _};
            batches = batches
                .into_iter()
                .map(|b| {
                    let schema_ref = b.schema();
                    let file_names: Vec<&str> =
                        schema_ref.fields().iter().map(|fl| fl.name().as_str()).collect();
                    let cols: Vec<Arc<dyn datafusion::arrow::array::Array>> = us
                        .fields()
                        .iter()
                        .enumerate()
                        .map(|(_ui, uf)| {
                            match file_names.iter().position(|x| *x == uf.name().as_str()) {
                                Some(pi) => datafusion::arrow::compute::cast(
                                    b.column(pi),
                                    uf.data_type(),
                                )
                                .unwrap_or_else(|_| {
                                    new_null_array(uf.data_type(), b.num_rows())
                                }),
                                None => new_null_array(uf.data_type(), b.num_rows()),
                            }
                        })
                        .collect();
                    datafusion::arrow::record_batch::RecordBatch::try_new(
                        Arc::clone(us),
                        cols,
                    )
                })
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|e| {
                    datafusion::common::DataFusionError::Execution(format!(
                        "read_csv: union projection failed for {f}: {e}"
                    ))
                })?;
        } else if let Some(order) = perm {
            batches = batches
                .into_iter()
                .map(|b| {
                    let b = b.project(&order)?;
                    // 重排后列类型可能 ≠ 统一 schema（mostly-null 文件自推断
                    // 常出 Utf8）——cast 对齐（raw Utf8 形态，提升在批后统一做）
                    let cols = (0..b.num_columns())
                        .map(|i| {
                            datafusion::arrow::compute::cast(
                                b.column(i),
                                raw_schema.field(i).data_type(),
                            )
                        })
                        .collect::<std::result::Result<Vec<_>, _>>()?;
                    datafusion::arrow::record_batch::RecordBatch::try_new(
                        Arc::clone(&raw_schema),
                        cols,
                    )
                })
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(|e| {
                    datafusion::common::DataFusionError::Execution(format!(
                        "read_csv: column reorder failed for {f}: {e}"
                    ))
                })?;
        }
        all_batches.extend(batches);
    }

    // DECIMAL 列提升：Utf8 文本 → Decimal128（精度无损，尾零保留）
    if !decimal_promote.is_empty() {
        all_batches = promote_decimal_batches(all_batches, &decimal_promote, Arc::clone(&mem_schema))?;
    }
    // 时间列提升：Utf8 批次值级 parse 重建（Time64(us)/Date32/Timestamp(us)）
    let all_batches = if temporal_promote.is_empty() {
        all_batches
    } else {
        promote_temporal_batches(all_batches, &temporal_promote, Arc::clone(&mem_schema))?
    };
    let all_batches = promote_custom_format_batches(
        all_batches,
        &custom_date_cols,
        &custom_ts_cols,
        Arc::clone(&mem_schema),
    )?;

    // 保序 provider（readahead 语料）：MemTable 会被 MemorySourceConfig 的
    // repartitioned 拆 N 分区 + Coalesce 交错合并 → row_number() OVER () 读入
    // 序语义破坏（单文件 50 万行 489472 错位实证）。OrderPreservingMemTable
    // 屏蔽 repartition，保持单分区读入序
    Ok(Arc::new(OrderPreservingMemTable::try_new(
        Arc::clone(&mem_schema),
        vec![all_batches],
    )) as Arc<dyn TableProvider>)
}
