//! 外部数据源全链（自 context.rs 1:1 下沉）：file/db 注册、meta 管理、schema 推断、连接测试。

use crate::datafusion::foreign_provider::{
    ExternalSourceKind, ForeignTableMeta, ForeignTableProvider,
};
use crate::datafusion::pks_provider::PksTableProvider;
use crate::engine::PksDb;
use crate::entity::EntityDef;
use crate::storage::pks_backend::StorageBackend;
use datafusion::catalog::TableProvider;
use datafusion::execution::session_state::{SessionState, SessionStateBuilder};
use datafusion::prelude::SessionContext;
use std::sync::{Arc, RwLock};
#[cfg(feature = "sql-compat")]
use crate::sql_compat::functions::*;

use super::PksSessionContext;

impl PksSessionContext {
#[cfg(test)]
    pub fn register_mem_external_table(
        &self,
        name: &str,
        provider: Arc<dyn TableProvider>,
        localized: bool,
    ) -> datafusion::common::Result<()> {
        self.ctx.register_table(name.to_string(), provider)?;
        let meta = ForeignTableMeta {
            source_id: name.into(),
            source_table: format!("mem://{}", name),
            pks_table: name.into(),
            localized,
            ..Default::default()
        };
        self.foreign_tables
            .insert(name.to_string(), Arc::new(RwLock::new(meta)));
        Ok(())
    }

    /// 🎯 注册自定义 SQL 函数（新类型系统支持）
    #[cfg(feature = "sql-compat")]
    #[cfg(any(test, feature = "sql-compat"))]
    pub(crate) fn register_custom_functions(ctx: &SessionContext) {
        use datafusion::logical_expr::ScalarUDF;

        // 注册日期函数
        ctx.register_udf(create_now_udf().expect("now_udf"));
        ctx.register_udf(create_current_date_udf().expect("current_date_udf"));
        // plan64 日期批续：PG isfinite（±infinity 哨兵判定，date/timestamp）
        ctx.register_udf(create_isfinite_udf().expect("isfinite_udf"));
        ctx.register_udf(create_date_add_udf().expect("date_add_udf"));
        ctx.register_udf(create_date_sub_udf().expect("date_sub_udf"));
        ctx.register_udf(create_date_format_udf().expect("date_format_udf"));

        // 注册 Decimal 数学函数
        ctx.register_udf(create_decimal_add_udf().expect("decimal_add_udf"));
        ctx.register_udf(create_decimal_sub_udf().expect("decimal_sub_udf"));
        ctx.register_udf(create_decimal_mul_udf().expect("decimal_mul_udf"));
        ctx.register_udf(create_decimal_div_udf().expect("decimal_div_udf"));
        // round 覆盖（同名替换内置）：DF54 round(x, 1000) 因子溢出产出 NaN
        // （10f64.powi(1000)=inf → x*inf/inf），scale 超界浮点输入透传原值
        ctx.register_udf(create_round_udf().expect("round_udf"));
        // typeof（DuckDB 口径 SQL 类型名；DF 只有 arrow_typeof——Arrow 名）
        ctx.register_udf(create_typeof_udf().expect("typeof_udf"));
        // hex（MySQL 口径：整数→大写十六进制，字符串→逐字节十六进制；BATCH-11 第二批）
        ctx.register_udf(create_hex_udf().expect("hex_udf"));
        // strict_double（BATCH-142 §三②：MySQL 严格模式写路径串数值化——
        // UPDATE/DELETE WHERE 隐转 1292 对齐；mywire dialect_rewrite 消费方）
        ctx.register_udf(create_strict_double_udf().expect("strict_double_udf"));
        // bin（MySQL 口径：整数→二进制字符串；BATCH-11 第二批）
        ctx.register_udf(create_bin_udf().expect("bin_udf"));
        // unhex（MySQL 口径：hex 串→字节串；BATCH-16 第二批）
        ctx.register_udf(create_unhex_udf().expect("unhex_udf"));
        // repeat 覆盖（MySQL 口径：数字隐式转字符串再重复；BATCH-16 第二批）
        ctx.register_udf(create_repeat_udf().expect("repeat_udf"));
        // rpad/lpad 覆盖（负长度 MySQL 空串语义，防 DF 内置 capacity overflow panic；
        // BATCH-17）
        ctx.register_udf(create_rpad_udf().expect("rpad_udf"));
        ctx.register_udf(create_lpad_udf().expect("lpad_udf"));
        // insert（MySQL 口径：字符串替换/插入 insert(str,pos,len,newstr)；BATCH-12 第二批）
        ctx.register_udf(create_insert_udf().expect("insert_udf"));
        // locate（MySQL 口径：locate(substr, str)；BATCH-13 第一批）
        ctx.register_udf(create_locate_udf().expect("locate_udf"));
        // mod（MySQL 口径：mod(a, b)；BATCH-13 第一批）
        ctx.register_udf(create_mod_udf().expect("mod_udf"));
        ctx.register_udf(create_booleq_udf().expect("booleq_udf"));
        ctx.register_udf(create_boolne_udf().expect("boolne_udf"));
        // plan70 ①：range / multirange 构造函数（range 617 桶 Invalid function 子集）。
        // 返回 canonical range 文本，清掉该簇 Invalid function 报错；区间比较运算符与
        // range 列类型属类型子系统深坑，本件不碰（登记挂账）。
        ctx.register_udf(create_int4range_udf().expect("int4range_udf"));
        ctx.register_udf(create_int8range_udf().expect("int8range_udf"));
        ctx.register_udf(create_numrange_udf().expect("numrange_udf"));
        ctx.register_udf(create_daterange_udf().expect("daterange_udf"));
        ctx.register_udf(create_tsrange_udf().expect("tsrange_udf"));
        ctx.register_udf(create_tstzrange_udf().expect("tstzrange_udf"));
        ctx.register_udf(create_textrange_udf().expect("textrange_udf"));
        // plan71 ⑫：几何算符 UDF（文本改写目标，geometry.slt）
        ctx.register_udf(create_geometry_length_udf().expect("geometry_length_udf"));
        ctx.register_udf(create_geometry_center_udf().expect("geometry_center_udf"));
        ctx.register_udf(create_geometry_is_vertical_udf().expect("geometry_is_vertical_udf"));
        ctx.register_udf(create_geometry_is_horizontal_udf().expect("geometry_is_horizontal_udf"));
        ctx.register_udf(create_geometry_distance_udf().expect("geometry_distance_udf"));
        ctx.register_udf(create_geometry_closest_point_udf().expect("geometry_closest_point_udf"));
        ctx.register_udf(create_geometry_box_compare_udf().expect("geometry_box_compare_udf"));
        ctx.register_udf(create_geometry_height_udf().expect("geometry_height_udf"));
        ctx.register_udf(create_geometry_width_udf().expect("geometry_width_udf"));
        ctx.register_udf(create_int4multirange_udf().expect("int4multirange_udf"));
        ctx.register_udf(create_int8multirange_udf().expect("int8multirange_udf"));
        ctx.register_udf(create_nummultirange_udf().expect("nummultirange_udf"));
        ctx.register_udf(create_datemultirange_udf().expect("datemultirange_udf"));
        ctx.register_udf(create_tstzmultirange_udf().expect("tstzmultirange_udf"));
        ctx.register_udf(create_textmultirange_udf().expect("textmultirange_udf"));
        ctx.register_udf(create_range_merge_udf().expect("range_merge_udf"));
        // plan71（BATCH-144 P0）：range 界函数六件 + 谓词三件（zz_rg mini 锚）
        ctx.register_udf(create_range_lower_udf().expect("range_lower_udf"));
        ctx.register_udf(create_range_upper_udf().expect("range_upper_udf"));
        ctx.register_udf(create_range_lower_inc_udf().expect("range_lower_inc_udf"));
        ctx.register_udf(create_range_upper_inc_udf().expect("range_upper_inc_udf"));
        ctx.register_udf(create_range_isempty_udf().expect("range_isempty_udf"));
        ctx.register_udf(create_range_contains_udf().expect("range_contains_udf"));
        ctx.register_udf(create_range_contained_udf().expect("range_contained_udf"));
        ctx.register_udf(create_range_overlap_udf().expect("range_overlap_udf"));
        // plan71 P0-③：集合运算/相邻函数族
        ctx.register_udf(create_range_adjacent_udf().expect("range_adjacent_udf"));
        ctx.register_udf(create_range_union_udf().expect("range_union_udf"));
        ctx.register_udf(create_range_intersect_udf().expect("range_intersect_udf"));
        ctx.register_udf(create_range_minus_udf().expect("range_minus_udf"));
        ctx.register_udf(create_range_strictly_left_udf().expect("range_strictly_left_udf"));
        ctx.register_udf(create_range_strictly_right_udf().expect("range_strictly_right_udf"));
        ctx.register_udf(create_range_not_extend_left_udf().expect("range_not_extend_left_udf"));
        ctx.register_udf(create_to_tsquery_udf().expect("to_tsquery_udf"));
        ctx.register_udf(create_ts_lexize_udf().expect("ts_lexize_udf"));
        // plan71 ⑰：类型构造/杂项 UDF（分类台账 full20：box 43/name 14/pg_size_pretty 6/circle 5）
        ctx.register_udf(create_box_ctor_udf().expect("box_ctor_udf"));
        ctx.register_udf(create_circle_ctor_udf().expect("circle_ctor_udf"));
        ctx.register_udf(create_name_ctor_udf().expect("name_ctor_udf"));
        ctx.register_udf(create_pg_size_pretty_udf().expect("pg_size_pretty_udf"));
        ctx.register_udf(create_range_not_extend_right_udf().expect("range_not_extend_right_udf"));
        // if（MySQL 口径：if(cond, then, else)；BATCH-13 第二批）
        ctx.register_udf(create_if_udf().expect("if_udf"));
        // truncate（MySQL 口径：truncate(x, d)；BATCH-13 第二批）
        ctx.register_udf(create_truncate_udf().expect("truncate_udf"));
        // MySQL 日期族（BATCH-13 第三批：datediff/timediff/makedate/maketime/addtime/subtime）
        ctx.register_udf(create_datediff_udf().expect("datediff_udf"));
        ctx.register_udf(create_timediff_udf().expect("timediff_udf"));
        ctx.register_udf(create_makedate_udf().expect("makedate_udf"));
        ctx.register_udf(create_maketime_udf().expect("maketime_udf"));
        ctx.register_udf(create_addtime_udf().expect("addtime_udf"));
        ctx.register_udf(create_subtime_udf().expect("subtime_udf"));
        // BATCH-43（语料战役）：MySQL 日期三新员
        ctx.register_udf(create_from_days_udf().expect("from_days_udf"));
        ctx.register_udf(create_sysdate_udf().expect("sysdate_udf"));
        ctx.register_udf(create_curdate_udf().expect("curdate_udf"));
        // plan62 F-02② 日期函数批量收编（登记册 A 类 MySQL 日期族 ~100 条；
        // 值语义 MySQL 手工锚定——dayname/dayofweek/dayofyear/weekday/
        // monthname/quarter/last_day/time_to_sec/period_add）
        ctx.register_udf(create_dayname_udf().expect("dayname_udf"));
        ctx.register_udf(create_monthname_udf().expect("monthname_udf"));
        ctx.register_udf(create_last_day_udf().expect("last_day_udf"));
        ctx.register_udf(create_dayofweek_udf().expect("dayofweek_udf"));
        ctx.register_udf(create_dayofyear_udf().expect("dayofyear_udf"));
        ctx.register_udf(create_weekday_udf().expect("weekday_udf"));
        ctx.register_udf(create_quarter_udf().expect("quarter_udf"));
        ctx.register_udf(create_month_udf().expect("month_udf"));
        ctx.register_udf(create_time_to_sec_udf().expect("time_to_sec_udf"));
        ctx.register_udf(create_period_add_udf().expect("period_add_udf"));
        // BATCH-49：BIT 算术文本桥的值语义件（rewrite_bit_arith_text 产出
        // 的 SQL 按名引用 bin_to_num——必须会话可解析）
        ctx.register_udf(crate::datafusion::mysql_type_bridge::bin_to_num_udf());
        // BATCH-49R：Bytes 字节串位运算件（③ atom 对改写按名引用
        // bytes_bitop——VARBINARY 按字节 & | ^，短侧左补零）
        ctx.register_udf(crate::datafusion::mysql_type_bridge::bytes_bitop_udf());
        // plan62 F-02①：位非件（文本桥 `~atom` 改写按名引用——整数域
        // bit_not / Bytes 列域 bytes_bitnot；DF 55 无 BitwiseNot 一元）
        ctx.register_udf(crate::datafusion::mysql_type_bridge::bit_not_udf());
        ctx.register_udf(crate::datafusion::mysql_type_bridge::bytes_bitnot_udf());
        // time/date/timestamp（MySQL 口径日期时间抽取/拼合；BATCH-21）
        ctx.register_udf(create_time_udf().expect("time_udf"));
        ctx.register_udf(create_date_udf().expect("date_udf"));
        ctx.register_udf(create_timestamp_udf().expect("timestamp_udf"));
        // PG ordered-set 聚合补齐（OLAP 追评 gap1）：percentile_disc / mode
        // ——DF 55 内置只有 percentile_cont，PG 分析迁移三件套缺两个。
        crate::datafusion::mysql_type_bridge::ordered_set_udaf::register_ordered_set_aggs(ctx);
        // DuckDB 专有聚合（plan63 duckdb 线方案 B 第二刀，2026-10-16）：
        // quantile_disc（指纹 52 条）+ approx_top_k（5 条）
        crate::datafusion::mysql_type_bridge::duckdb_aggs::register_duckdb_aggs(ctx);
        // group_concat（BATCH-54）：MySQL 口径别名，直接复用 DF 55 内置
        // string_agg 聚合（with_aliases 零包装；分隔符走第二参，与
        // string_agg(expr, delim) 同构）。BATCH-35/36 挂账销账。
        {
            use datafusion::functions_aggregate::string_agg::string_agg_udaf;
            // string_agg_udaf() 返回 Arc<AggregateUDF>；with_aliases 按值收
            // AggregateUDF——clone 出值、挂别名后交注册表（register_udaf 内部
            // 自行 Arc 包回）。
            let aliased = string_agg_udaf().as_ref().clone().with_aliases(["group_concat"]);
            ctx.register_udaf(aliased);
        }
        // plan62 F-02③ 聚合别名批量（Invalid function 指纹 std 53 / variance 15）：
        // MySQL `STD(x)` = stddev_samp、`VARIANCE(x)` = var_samp——但 DF 55 内置
        // stddev/variance 对 NaN/Inf 输入返 0（PG 返 NaN），plan70 清偿以自定义
        // UDAF 覆盖（NaN/Inf → NaN，Welford 累积；见 variance_nan.rs）。
        crate::datafusion::mysql_type_bridge::variance_nan::register_var_std_nan(ctx);
        crate::datafusion::mysql_type_bridge::variance_nan::register_var_std_aliases(ctx);
        // regexp_matches（pg-regress v5 指纹 19 处，2026-10-09）：PG 复数形
        // 别名 = DF 55 内置单数形 regexp_match 标量 UDF（with_aliases 零包装，
        // group_concat 同款模式）。PG 语义上 matches 返回 setof text[]，但语料
        // 用法（regexp_matches(str, pattern) 标量位）与 match 签名一致——别名
        // 即收编；setof 展开面如有残余按新缺口另立。
        {
            use datafusion::functions::regex::regexp_match;
            let aliased = regexp_match().as_ref().clone().with_aliases(["regexp_matches"]);
            ctx.register_udf(aliased);
        }
        // 批次二：含 backref/lookaround 的 ~ 族表达式由 rewrite_backref_regex 改写
        // 为 pks_regex_match（fancy-regex 引擎，支持 \1..\9 反向引用与 lookaround）；
        // 其余模式仍走 DF 内建 regex 快路径。注册 UDF 供改写层调用。
        ctx.register_udf(crate::sql_compat::regex_backref::pks_regex_match_udf());
        // 函数位同款：`regexp_match(es)(s, p)` 含 lookaround 时由改写层改到
        // pks_regexp_match（fancy-regex，返回 List<Utf8>，与 DF 内建 regexp_match 同型）。
        ctx.register_udf(crate::sql_compat::regex_backref::pks_regexp_match_udf());
        // 批次三：SUBSTRING ... SIMILAR ... / SUBSTRING ... FROM ... FOR ...（SIMILAR 子串提取）、
        // SUBSTRING(... FROM <regex>)（POSIX 正则子串）、`x SIMILAR TO y [ESCAPE z]`
        // 运算符，由 rewrite_substring_similar 改写到以下三个 UDF（引擎原本不识别 SIMILAR）。
        ctx.register_udf(crate::sql_compat::substring_similar::pks_substring_similar_udf());
        ctx.register_udf(crate::sql_compat::substring_similar::pks_substring_regex_udf());
        ctx.register_udf(crate::sql_compat::substring_similar::pks_similar_to_udf());
        // 批次（LIKE ESCAPE）：`X [I]LIKE Y ESCAPE 'z'`（任意转义符）由 rewrite_like_escape
        // 改写到 pks_like / pks_ilike（DF 内建 LIKE 仅支持反斜杠转义）。
        ctx.register_udf(crate::sql_compat::like_escape::pks_like_udf());
        ctx.register_udf(crate::sql_compat::like_escape::pks_ilike_udf());
        // PG normalize(text [, form])：Unicode 规范化（NFC/NFD/NFKC/NFKD）。
        // form 裸关键字由 rewrite_normalize_forms 转成字符串字面量。
        ctx.register_udf(crate::sql_compat::normalize::pks_normalize_udf());
        // etag（MySQL HeatWave 列指纹，确定性哈希；BATCH-28）
        ctx.register_udf(create_etag_udf().expect("etag_udf"));
        // like_range_min/max（MySQL 模式范围扫描边界；BATCH-28）
        ctx.register_udf(create_like_range_min_udf().expect("like_range_min_udf"));
        ctx.register_udf(create_like_range_max_udf().expect("like_range_max_udf"));
        // match_against（MySQL MATCH...AGAINST 全文检索；BATCH-29）
        ctx.register_udf(create_match_against_udf().expect("match_against_udf"));
        // format（MySQL FORMAT(x,d) 千分位格式化；BATCH-29）
        ctx.register_udf(create_format_udf().expect("format_udf"));
        // MySQL 函数长尾第一组（BATCH-35）：11 函数批量注册
        for (_name, udf) in crate::sql_compat::math_functions::fn_tail_udfs() {
            ctx.register_udf(udf);
        }
        // plan62 F-02③ MySQL 标量函数批量（Invalid function A 类候选：
        // strcmp/space/quote/to_base64/from_base64/sha2/is_uuid/week/
        // timestampdiff/time_format/convert_tz——指纹面 ~280 条）
        for (_name, udf) in crate::sql_compat::math_functions::plan62_fn_batch_udfs() {
            ctx.register_udf(udf);
        }
        // pg-regress/duckdb 批 C：ENUM 函数族（enum_range/boundary/first/last/
        // code——指纹面 23 条；labels 走进程级镜像，见 enum_functions.rs 头注）
        for (_name, udf) in crate::sql_compat::math_functions::enum_fn_udfs() {
            ctx.register_udf(udf);
        }
        // duckdb 函数第四组（2026-10-15）：strftime/strptime/try_strptime/
        // regexp_extract_all/printf/prefix/suffix/damerau_levenshtein
        // ——指纹面 ~450 条（strftime 101/regexp_extract_all 84/printf 44…）
        for (_name, udf) in crate::sql_compat::math_functions::duckdb_fn_batch4_udfs() {
            ctx.register_udf(udf);
        }
        // ST_* 空间函数族最小收编（BATCH-32；构造直通 + 谓词简化，真几何挂 pks-spatial）
        ctx.register_udf(create_st_geom_from_text_udf().expect("st_geomfromtext"));
        ctx.register_udf(create_st_point_from_text_udf().expect("st_pointfromtext"));
        ctx.register_udf(create_st_polygon_from_text_udf().expect("st_polygonfromtext"));
        ctx.register_udf(create_st_as_text_udf().expect("st_astext"));
        ctx.register_udf(create_st_within_udf().expect("st_within"));
        ctx.register_udf(create_st_disjoint_udf().expect("st_disjoint"));
        // 裸空间构造族 Point/LineString/Polygon（BATCH-32 补充）
        ctx.register_udf(create_spatial_ctor_point_udf().expect("point"));
        ctx.register_udf(create_spatial_ctor_linestring_udf().expect("linestring"));
        ctx.register_udf(create_spatial_ctor_polygon_udf().expect("polygon"));

        // 注册 Array/Enum/UUID 函数
        ctx.register_udf(create_array_length_udf().expect("array_length_udf"));
        ctx.register_udf(create_array_get_udf().expect("array_get_udf"));
        ctx.register_udf(create_array_contains_udf().expect("array_contains_udf"));
        ctx.register_udf(create_is_valid_enum_udf().expect("is_valid_enum_udf"));
        ctx.register_udf(create_generate_uuid_udf().expect("generate_uuid_udf"));

        // 注册 JSONB 操作符面 UDF（handoff ②，2026-10-06）：PG JSON 操作符
        // `->`/`->>`/`#>`/`#>>`/`@>`/`<@` 由 df_jsonop 改写为下列 UDF 调用。
        ctx.register_udf(create_json_get_udf().expect("json_get_udf"));
        ctx.register_udf(create_json_get_text_udf().expect("json_get_text_udf"));
        // plan65 S8：jsonb 下标读取（df_jsonop 把 `x['k']`/`x[0]` 改写为本 UDF）。
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::jsonb_subscript_get_udf(),
        );
        // plan65 S8b：UPDATE 下标赋值（parse 前文本改写产出本 UDF 调用）。
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::jsonb_subscript_set_udf(),
        );
        ctx.register_udf(create_json_path_get_udf().expect("json_path_get_udf"));
        ctx.register_udf(create_json_path_get_text_udf().expect(
            "json_path_get_text_udf",
        ));
        // plan63 批 L：json 型 `#>`/`#>>` 出口（df_jsonop 双型分叉——
        // `::json` 左参走 raw 紧凑渲染，`::jsonb`/裸列走 PG 规范化）。
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::json_path_get_raw_udf(),
        );
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::json_path_get_text_raw_udf(),
        );
        // plan65 S20：`->`/`->>` 的 json 型出口（同上双型分叉，扩展到 Arrow/
        // LongArrow——PG json 输出 = 源文本 byte-span，非归一渲染）。
        ctx.register_udf(crate::sql_compat::jsonb_functions::json_get_raw_udf());
        ctx.register_udf(crate::sql_compat::jsonb_functions::json_get_text_raw_udf());
        ctx.register_udf(create_json_contains_udf().expect("json_contains_udf"));
        // plan63 批 H+：`?`/`?|`/`?&` 键存在族（`?` 操作符由 df_jsonop 改写
        // 到达；函数面 jsonb_exists/any/all 同名直收，jsonb.slt:1854-:2009）。
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::jsonb_exists_udf(),
        );
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::jsonb_exists_any_udf(),
        );
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::jsonb_exists_all_udf(),
        );
        // plan65 S25-B3：jsonb 结构化比较六族（`j > '…'` 等经 df_jsonop
        // 改写到达；裸函数名同步在册——jsonb.slt:2666/:2671 指纹面）。
        ctx.register_udf(crate::sql_compat::jsonb_functions::jsonb_gt_udf());
        ctx.register_udf(crate::sql_compat::jsonb_functions::jsonb_ge_udf());
        ctx.register_udf(crate::sql_compat::jsonb_functions::jsonb_lt_udf());
        ctx.register_udf(crate::sql_compat::jsonb_functions::jsonb_le_udf());
        ctx.register_udf(crate::sql_compat::jsonb_functions::jsonb_eq_udf());
        ctx.register_udf(crate::sql_compat::jsonb_functions::jsonb_ne_udf());
        // plan65 S25-B3：object_keys 投影面 List 承载（df_jsonop 改写
        // `json_object_keys(expr)` → `unnest(jsonb_object_keys_arr(expr))`）。
        ctx.register_udf(crate::sql_compat::jsonb_functions::jsonb_object_keys_arr_udf());
        // plan68 第一批：tsvector 求值族（to_tsvector/json_to_tsvector/
        // jsonb_to_tsvector）——替代 rewrite_pg_fulltext 的剥除策略，词位
        // 文本出口（'lex':pos），词典 simple/english。
        ctx.register_udf(crate::sql_compat::tsvector_functions::to_tsvector_udf());
        ctx.register_udf(crate::sql_compat::tsvector_functions::json_to_tsvector_udf());
        ctx.register_udf(crate::sql_compat::tsvector_functions::jsonb_to_tsvector_udf());
        // plan68 第二批：ts_headline 双名（json 紧凑 / jsonb 归一渲染口径，
        // 改写层按输入列型选名）。
        ctx.register_udf(crate::sql_compat::tsvector_functions::ts_headline_udf());
        ctx.register_udf(crate::sql_compat::tsvector_functions::ts_headline_jsonb_udf());
        // plan63 批 I：jsonb 长尾标量件——contains 函数面（<@ 交换操作数）/
        // extract_path 族（json 同名 with_aliases）/delete 族/array_length/
        // build_array（零参合法，variadic_any 承载——D 批 build_object 零参
        // 报错面同族）。
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::jsonb_contains_fn_udf(),
        );
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::jsonb_contained_udf(),
        );
        // plan65 S20：json 名不再 `with_aliases` 挂 jsonb 实现——PG json
        // 出口是源文本 byte-span 原文，归一渲染改空格（json.slt:694/:714 锚）。
        // jsonb 两个名字册保持原实现（jsonb.slt:1276 族 12 条）。
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::jsonb_extract_path_udf(),
        );
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::jsonb_extract_path_text_udf(),
        );
        ctx.register_udf(crate::sql_compat::jsonb_functions::json_extract_path_udf());
        ctx.register_udf(crate::sql_compat::jsonb_functions::json_extract_path_text_udf());
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::jsonb_delete_udf(),
        );
        // plan65 S9：`jsonb || jsonb` 合并（df_jsonop 的 `||` 改写目标，
        // 仅当任一侧确定是 JSON 值时触发）。
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::jsonb_concat_udf(),
        );
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::jsonb_delete_path_udf(),
        );
        {
            let aliased = crate::sql_compat::jsonb_functions::jsonb_array_length_udf()
                .with_aliases(["json_array_length"]);
            ctx.register_udf(aliased);
        }
        // plan65 S9：pg_column_size（jsonb 等值比较面，规范化后取字节长）
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::pg_column_size_udf(),
        );
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::jsonb_build_array_udf(),
        );
        // plan70 byte-span 清偿（json.slt:1555 实锚）：`json_build_array` 是
        // PG **json** 类型口径（合法 JSON 文本原样透传 + `", "` 分隔），与
        // `jsonb_build_array`（解析 + 归一重渲染加空格）是两种类型语义——
        // 此前以 with_aliases 复用 jsonb 实现，json 型字面量被 jsonb 归一
        // 加空格（`{"x": 3, "y": [1,2,3]}` → `{"x": 3, "y": [1, 2, 3]}`，
        // 即 plan68 §3 byte-span 挂账）。仿 plan63 批 F json_build_object
        // 的独立口径实现（jsonpath_functions.rs）。
        ctx.register_udf(
            crate::sql_compat::jsonpath_functions::json_build_array_udf(),
        );
        // plan63 批 J：jsonb cast 规范化（`'...'::jsonb` 字面量折叠出口——
        // PG jsonb 存储语义 parse+渲染，json 型透传不受影响）。
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::jsonb_normalize_udf(),
        );
        // plan63 批 M：jsonpath cast 规范化（`'...'::jsonpath` → PG
        // jsonpath_out 规范形态：键引号/算术括号/lax 省略/filter 紧贴）。
        ctx.register_udf(crate::sql_compat::jsonpath_functions::jsonpath_udf());
        // plan63 批 K：row_to_json（ROW 构造器经 df_jsonop 改写为 make_array
        // 到达）/ array_to_json（PG 数组文本承载）。
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::row_to_json_udf(),
        );
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::array_to_json_udf(),
        );
        // plan65 S14：子查询别名复合行折叠的命名对象件（df_aliasrow 改写
        // `row_to_json(q)` 时按名引用；输出 json 紧凑口径 + 列序）。
        ctx.register_udf(
            crate::sql_compat::jsonb_functions::pks_row_to_json_named_udf(),
        );
        // plan65 S5c：populate/to_record 族的**投影形态**
        // （`SELECT json_populate_record(base, json)`）——FROM 形态走同名
        // UDTF，标量解析面无 UDF 时 DF 报 `Invalid function`（26 条实锚）。
        for name in [
            "json_populate_record",
            "jsonb_populate_record",
            "json_to_record",
            "jsonb_to_record",
            "json_populate_recordset",
            "jsonb_populate_recordset",
            "json_to_recordset",
            "jsonb_to_recordset",
        ] {
            ctx.register_udf(
                crate::sql_compat::jsonb_functions::record_passthrough_udf(name),
            );
        }
        // plan63 批 I-③：each/array_elements/object_keys 族 UDTF（FROM 形态
        // 直接命中；SELECT 投影单表达式由 df_jsonop SRF 归一——仅
        // array_elements 族，each 族投影走标量复合文本不归一）。
        for (name, udtf) in crate::sql_compat::jsonb_functions::json_each_family_udtfs() {
            ctx.register_udtf(name, udtf);
        }
        // each 标量形态（`(key,"value")` 复合文本承载，:1785/:1792 锚）。
        // plan65 S24a：json/jsonb 双名各绑自身口径（json 型值列原文跨度
        // `[1,2,3]`，json.slt:656 实锚；jsonb 归一 `[1, 2, 3]`）+ each_text
        // 双名注册（此前 json_each_text 投影面 Invalid function，
        // json.slt:672/jsonb.slt:774 实锚）。each_text 文本口径两型同，
        // 交叉别名仅补名册（名字在册、实现一致）。
        {
            ctx.register_udf(
                crate::sql_compat::jsonb_functions::jsonb_each_scalar_udf_raw(
                    "jsonb_each", false,
                ),
            );
            ctx.register_udf(
                crate::sql_compat::jsonb_functions::jsonb_each_scalar_udf_raw(
                    "jsonb_each_text", false,
                ),
            );
            ctx.register_udf(
                crate::sql_compat::jsonb_functions::jsonb_each_scalar_udf_raw(
                    "json_each", true,
                ),
            );
            ctx.register_udf(
                crate::sql_compat::jsonb_functions::jsonb_each_scalar_udf_raw(
                    "json_each_text", true,
                ),
            );
        }
        // plan62 F-01：jsonb_set/jsonb_insert（jsonb_set 20 / jsonb_insert 21 指纹面）
        ctx.register_udf(create_jsonb_set_udf().expect("jsonb_set_udf"));
        // 批 J：jsonb_set_lax 别名（:4965 族——null_value_treatment 第 4 参
        // 差异面语料全 true/false 简形态，与 set 同构收编；深 lax 语义挂账）
        {
            let aliased = create_jsonb_set_udf()
                .expect("jsonb_set_udf")
                .with_aliases(["jsonb_set_lax"]);
            ctx.register_udf(aliased);
        }
        ctx.register_udf(create_jsonb_insert_udf().expect("jsonb_insert_udf"));
        // plan63 批 C：PG jsonpath 函数族（jsonb_path_query/query_array/
        // query_first/exists/match，jsonb_jsonpath.slt 330 块语料）。命名参数
        // （silent => / vars =>）由 df_jsonop 转写层剥成位置参数后到达。
        ctx.register_udf(create_jsonb_path_query_udf().expect("jsonb_path_query_udf"));
        ctx.register_udf(
            create_jsonb_path_query_array_udf().expect("jsonb_path_query_array_udf"),
        );
        ctx.register_udf(
            create_jsonb_path_query_first_udf().expect("jsonb_path_query_first_udf"),
        );
        ctx.register_udf(create_jsonb_path_exists_udf().expect("jsonb_path_exists_udf"));
        ctx.register_udf(create_jsonb_path_match_udf().expect("jsonb_path_match_udf"));
        // plan63 批 D：`@?`/`@@` 操作符内部 UDF（吞软错口径，df_jsonop 改写
        // 按名引用 jsonpath_op_exists / jsonpath_op_match）。
        ctx.register_udf(create_jsonpath_op_exists_udf().expect("jsonpath_op_exists_udf"));
        ctx.register_udf(create_jsonpath_op_match_udf().expect("jsonpath_op_match_udf"));
        // plan63 批 D+：jsonb_build_object（全语料 51 处；:807/:831 真值表 +
        // json/jsonb.slt 各 24 处）。
        ctx.register_udf(create_jsonb_build_object_udf().expect("jsonb_build_object_udf"));
        // plan63 批 F：json_build_object（PG json 类型口径：插入序 + " : "）。
        ctx.register_udf(create_json_build_object_udf().expect("json_build_object_udf"));
        // plan63 批 G+：json/jsonb 标量函数族七件（typeof / to_json(b) /
        // strip_nulls(b) / object(b) / pretty——json/jsonb.slt ~70 条面）。
        // jsonb_typeof 同名别名收编 json_typeof（同语义单函数双名）。
        {
            let aliased = create_jsonb_typeof_udf()
                .expect("jsonb_typeof_udf")
                .with_aliases(["json_typeof"]);
            ctx.register_udf(aliased);
        }
        ctx.register_udf(create_to_json_udf().expect("to_json_udf"));
        ctx.register_udf(create_to_jsonb_udf().expect("to_jsonb_udf"));
        ctx.register_udf(create_json_strip_nulls_udf().expect("json_strip_nulls_udf"));
        ctx.register_udf(create_jsonb_strip_nulls_udf().expect("jsonb_strip_nulls_udf"));
        ctx.register_udf(create_json_object_udf().expect("json_object_udf"));
        ctx.register_udf(create_jsonb_object_udf().expect("jsonb_object_udf"));
        // plan65 S13：json[b]_object_agg 聚合（PG 语义 UDAF：插入序、NULL key
        // 跳过、json/jsonb 两种输出格式；实现见 pg_json_agg.rs 文件头）。
        crate::datafusion::pg_json_agg::register_pg_json_object_aggs(ctx);
        // plan65 S14：子查询别名复合行的 json[b]_agg 聚合（命名对象数组，
        // json 紧凑 / jsonb 空格两口径；实现见 pg_row_json.rs 文件头）。
        crate::datafusion::pg_row_json::register_pg_row_json_aggs(ctx);
        ctx.register_udf(create_jsonb_pretty_udf().expect("jsonb_pretty_udf"));
        // plan63 批 H：`jsonb_path_query_tz` 拆独立 UDF（原批 D with_aliases
        // 零包装收编）——时区语境真实分叉：time↔timetz 跨型比较仅 `_tz`
        // 语境合法（PG jsonpath_exec.c checkTimezoneIsUsedForCast：非 tz
        // 函数报 "cannot convert ... without time zone usage"）。
        ctx.register_udf(
            crate::sql_compat::jsonpath_functions::jsonb_path_query_tz_udf(),
        );
        // plan63 批 C：`jsonb_path_query` 表函数（PG SRF 多行展开）——
        // FROM 形态直接命中；SELECT 投影单表达式形态由 df_jsonop 归一为 FROM。
        ctx.register_udtf(
            "jsonb_path_query",
            crate::sql_compat::jsonpath_functions::jsonb_path_query_table_udtf(),
        );
        // 批 F：`jsonb_path_query_tz` 同为 SRF（df_jsonop 归一保留原函数名，
        // UDTF 须同名注册）；批 H：tz 位分叉（timetz GMT 序 + zone 决胜）。
        ctx.register_udtf(
            "jsonb_path_query_tz",
            crate::sql_compat::jsonpath_functions::jsonb_path_query_tz_table_udtf(),
        );
        // MySQL 咨询锁 / XML 抽取（③ 收编，2026-10-08）
        ctx.register_udf(create_get_lock_udf().expect("get_lock_udf"));
        ctx.register_udf(create_release_lock_udf().expect("release_lock_udf"));
        ctx.register_udf(create_extractvalue_udf().expect("extractvalue_udf"));
        // PG 咨询锁族（plan64 收尾批）：与 GET_LOCK 同一进程级锁表，函数名/
        // 键形态对齐 PG（bigint 单键 / int,int 双键）。简化为非阻塞 try 语义
        //（返回 1/0），真实阻塞见 lock_functions.rs 文件头声明。
        ctx.register_udf(crate::sql_compat::math_functions::pg_advisory_lock_udf());
        ctx.register_udf(crate::sql_compat::math_functions::pg_try_advisory_lock_udf());
        ctx.register_udf(crate::sql_compat::math_functions::pg_advisory_unlock_udf());
        ctx.register_udf(crate::sql_compat::math_functions::pg_advisory_is_locked_udf());
        // BATCH-95：PG 输入校验函数族（pg-regress 210 query 站点）。
        // is_valid = 标量布尔；error_info = 4 列 SRF（UDTF，常量入参）。
        ctx.register_udf(crate::sql_compat::math_functions::pg_input_is_valid_udf());
        ctx.register_udtf(
            "pg_input_error_info",
            crate::sql_compat::math_functions::pg_input_error_info_udtf(),
        );
        // plan65 S2a：PG make_timestamptz（6/7 参；tz 参数受理数字偏移/
        // IANA/POSIX/缩写，±16 域与无符号数字按 PG 报错——pinned 三条）
        ctx.register_udf(crate::sql_compat::date_functions::make_timestamptz_udf());
        // plan65 S1 残差（BATCH-115）：PG AT TIME ZONE 双向转换
        // （naive→timestamptz / tz-aware→timestamp；由 df_attimezone 改写
        // Expr::AtTimeZone 分派到此对 UDF）
        ctx.register_udf(crate::sql_compat::date_functions::at_time_zone_to_timestamptz_udf());
        ctx.register_udf(crate::sql_compat::date_functions::at_time_zone_to_timestamp_udf());
        // plan65 S2b：pg_sleep 限长 no-op（对齐 sleep 的语料策略：真睡会拖
        // 全量跑批；上限 5s 防真等，>5s 报错拒挂死）+ date_subtract 别名
        // （PG14 语义 timestamptz − interval；DF 内置 date_sub 语义面兼容）
        ctx.register_udf(crate::sql_compat::math_functions::pg_sleep_udf());
        ctx.register_udf(crate::sql_compat::math_functions::date_subtract_udf());
        // plan69 项 B：PG justify_* 区间归一化族（interval → interval）
        ctx.register_udf(crate::sql_compat::math_functions::justify_interval_udf());
        ctx.register_udf(crate::sql_compat::math_functions::justify_days_udf());
        ctx.register_udf(crate::sql_compat::math_functions::justify_hours_udf());

        // pgvector SQL 面（plan60 §9.3.7 → §9.3.8，2026-10-08）：`::vector`
        // 家族 cast 与 `<=>`/`<->` 由 df_vectorop 改写为下列 UDF 调用。
        ctx.register_udf(create_to_vector_udf().expect("to_vector_udf"));
        ctx.register_udf(create_to_vector_dim_udf().expect("to_vector_dim_udf"));
        ctx.register_udf(create_to_halfvec_udf().expect("to_halfvec_udf"));
        ctx.register_udf(create_to_sparsevec_udf().expect("to_sparsevec_udf"));
        ctx.register_udf(create_to_bit_udf().expect("to_bit_udf"));
        ctx.register_udf(create_l2_distance_udf().expect("l2_distance_udf"));
        ctx.register_udf(create_cosine_distance_udf().expect("cosine_distance_udf"));
        ctx.register_udf(create_inner_product_udf().expect("inner_product_udf"));
        ctx.register_udf(create_l1_distance_udf().expect("l1_distance_udf"));
        ctx.register_udf(create_hamming_distance_udf().expect("hamming_distance_udf"));
        ctx.register_udf(create_jaccard_distance_udf().expect("jaccard_distance_udf"));
        ctx.register_udf(create_l2_norm_udf().expect("l2_norm_udf"));
        ctx.register_udf(create_vector_norm_udf().expect("vector_norm_udf"));
        ctx.register_udf(create_l2_normalize_udf().expect("l2_normalize_udf"));
        ctx.register_udf(create_vector_dims_udf().expect("vector_dims_udf"));
        ctx.register_udf(create_subvector_udf().expect("subvector_udf"));
        ctx.register_udf(create_binary_quantize_udf().expect("binary_quantize_udf"));
        ctx.register_udf(create_vector_add_udf().expect("vector_add_udf"));
        ctx.register_udf(create_vector_sub_udf().expect("vector_sub_udf"));
        ctx.register_udf(create_vector_mul_udf().expect("vector_mul_udf"));
        ctx.register_udf(create_vector_div_udf().expect("vector_div_udf"));
        ctx.register_udf(create_vector_cmp_udf().expect("vector_cmp_udf"));
        ctx.register_udf(create_halfvec_cmp_udf().expect("halfvec_cmp_udf"));
        ctx.register_udf(create_sparsevec_cmp_udf().expect("sparsevec_cmp_udf"));
        // 比较操作符族 + 拼接 + 聚合支撑（plan60 §9.3.8 二波，2026-10-08）：
        // `< <= = != >= >` / `||` 由 df_vectorop 改写为 UDF（pgvector btree
        // 词典序 + 拼接语义）；accum/combine/avg/sum 是 unnest 聚合面。
        ctx.register_udf(create_array_fill_udf().expect("array_fill_udf"));
        ctx.register_udf(create_negative_inner_product_udf().expect("negative_inner_product_udf"));
        ctx.register_udf(create_to_vector_array_udf().expect("to_vector_array_udf"));
        ctx.register_udf(create_to_vector_list_udf().expect("to_vector_list_udf"));
        ctx.register_udf(create_to_halfvec_list_udf().expect("to_halfvec_list_udf"));
        ctx.register_udf(create_to_sparsevec_list_udf().expect("to_sparsevec_list_udf"));
        ctx.register_udf(create_vector_avg_of_udf().expect("vector_avg_of_udf"));
        ctx.register_udf(create_vector_sum_of_udf().expect("vector_sum_of_udf"));
        ctx.register_udf(create_to_pg_array_udf().expect("to_pg_array_udf"));
        ctx.register_udf(create_l2_normalize_sparse_udf().expect("l2_normalize_sparse_udf"));
        ctx.register_udf(create_halfvec_avg_udf().expect("halfvec_avg_udf"));
        ctx.register_udf(create_halfvec_accum_udf().expect("halfvec_accum_udf"));
        ctx.register_udf(create_halfvec_combine_udf().expect("halfvec_combine_udf"));
        ctx.register_udf(create_halfvec_sum_udf().expect("halfvec_sum_udf"));
        ctx.register_udf(create_l2_normalize_half_udf().expect("l2_normalize_half_udf"));
        ctx.register_udf(create_vector_lt_udf().expect("vector_lt_udf"));
        ctx.register_udf(create_vector_le_udf().expect("vector_le_udf"));
        ctx.register_udf(create_vector_eq_udf().expect("vector_eq_udf"));
        ctx.register_udf(create_vector_ne_udf().expect("vector_ne_udf"));
        ctx.register_udf(create_vector_ge_udf().expect("vector_ge_udf"));
        ctx.register_udf(create_vector_gt_udf().expect("vector_gt_udf"));
        ctx.register_udf(create_vector_concat_udf().expect("vector_concat_udf"));
        ctx.register_udf(create_vector_accum_udf().expect("vector_accum_udf"));
        ctx.register_udf(create_vector_combine_udf().expect("vector_combine_udf"));
        ctx.register_udf(create_vector_avg_udf().expect("vector_avg_udf"));
        ctx.register_udf(create_vector_sum_udf().expect("vector_sum_udf"));
    }
}

/// 把数据库连接串解析为 PG/MySQL 连接池需要的参数 map。
///
/// 连接串格式：`scheme://[user[:password]@]host[:port][/database]`
/// （由 import handler 以 `{db_type}://{user}:{password}@{host}:{port}/{database}` 拼接）。
///
/// 返回的 map 键名与 datafusion-table-providers 约定一致：
/// `host` / `user` / `pass` / `db` / `port`（PG 用 `port`，MySQL 用 `tcp_port`）。
/// 同时写入 `tcp_port` 以兼容 MySQL 连接池。
// 门放宽为 datafusion-integration（默认启用）：本函数是纯字符串解析、零
// table-providers 依赖，仅消费方在 external-tables 门下——门过宽曾使解析/
// 脱敏契约测试被 external-tables 编译断连坐（table-providers 0.13 钉 DF54）。
#[cfg(feature = "datafusion-integration")]
#[allow(dead_code)]
pub(crate) fn parse_conn_str_params(
    conn_str: &str,
) -> std::collections::HashMap<String, secrecy::SecretString> {
    use secrecy::SecretString;
    use std::collections::HashMap;
    let mut params: HashMap<String, SecretString> = HashMap::new();

    let after_scheme = conn_str
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(conn_str);
    // 剥离 path
    let authority_db = after_scheme
        .split_once('/')
        .map(|(a, db)| (a, Some(db)))
        .unwrap_or((after_scheme, None));

    // 剥离 userinfo
    let (userinfo, host_port) = match authority_db.0.rsplit_once('@') {
        Some((info, hp)) => (Some(info), hp),
        None => (None, authority_db.0),
    };

    // 解析 userinfo: user[:password]
    if let Some(ui) = userinfo {
        if let Some((u, p)) = ui.split_once(':') {
            if !u.is_empty() {
                params.insert("user".into(), SecretString::from(u.to_string()));
            }
            if !p.is_empty() {
                params.insert("pass".into(), SecretString::from(p.to_string()));
            }
        } else if !ui.is_empty() {
            params.insert("user".into(), SecretString::from(ui.to_string()));
        }
    }

    // 解析 host[:port]
    let (host, port) = match host_port.rsplit_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (host_port, None),
    };
    if !host.is_empty() {
        params.insert("host".into(), SecretString::from(host.to_string()));
    }
    if let Some(p) = port {
        // PG 用 "port"，MySQL 用 "tcp_port"——两者都写入以兼容
        params.insert("port".into(), SecretString::from(p.to_string()));
        params.insert("tcp_port".into(), SecretString::from(p.to_string()));
    }

    // database（path 首段）
    if let Some(db) = authority_db.1 {
        let db = db.split(['?', '#']).next().unwrap_or(db);
        if !db.is_empty() {
            params.insert("db".into(), SecretString::from(db.to_string()));
        }
    }

    params
}

// cfg 门与被测函数对齐：parse_conn_str_params 在 external-tables 门后，
// 单测也须同门（原 datafusion-integration 门导致 lib test 在该组合下编译炸，
// E0432 unresolved import——pre-existing，随 2026-09-07 sweep 回归一起修）。

/// 本地化状态快照（供 `update_external` 保留旧进度用）。
pub(crate) struct LocalizationState {
    pub(crate) localized: bool,
    pub(crate) rows_copied: i64,
    pub(crate) row_count: i64,
    pub(crate) last_query_at: Option<String>,
    pub(crate) last_copy_at: Option<String>,
}

/// 对外暴露的错误信息中，移除可能包含的明文密码片段。
///
/// 部分数据库驱动在连接失败的错误消息中会回显连接串（含密码），
/// 此函数把 `user:password@` 段替换为 `user:***@`。
// 门放宽为 datafusion-integration：纯字符串脱敏函数零 external 依赖（理由同
// parse_conn_str_params）——安全契约（密码不出现在 API 错误消息）须默认面可测。
#[cfg(feature = "datafusion-integration")]
#[allow(dead_code)]
pub(crate) fn mask_error(msg: &str) -> String {
    if !msg.contains("://") {
        return msg.to_string();
    }
    // 移除 `user:password@` 段（简单启发式：scheme:// 后到 @ 之间有冒号的替换密码）
    let mut result = msg.to_string();
    if let Some(scheme_end) = result.find("://") {
        let after_scheme = &result[scheme_end + 3..];
        if let Some(at_pos) = after_scheme.rfind('@') {
            let userinfo = &after_scheme[..at_pos];
            if let Some(colon_pos) = userinfo.find(':') {
                let abs_colon = scheme_end + 3 + colon_pos;
                let abs_at = scheme_end + 3 + at_pos;
                result.replace_range(abs_colon + 1..abs_at, "***");
            }
        }
    }
    result
}

#[cfg(all(test, feature = "sql-compat"))]
mod group_concat_alias_tests {
    use super::PksSessionContext;
    use datafusion::prelude::*;

    /// BATCH-54：group_concat 别名 = DF55 内置 string_agg（with_aliases 零包装）。
    /// 无分隔符形态：MySQL group_concat(x) 默认逗号——string_agg 单参签名
    /// 要求 (expr, delim)，无分隔符用法由 planner 层 coerce；此处钉两参契约。
    #[tokio::test]
    async fn group_concat_alias_two_arg() {
        let ctx = datafusion::prelude::SessionContext::new();
        PksSessionContext::register_custom_functions(&ctx);
        ctx.sql("CREATE TABLE t(k INT, v VARCHAR)")
            .await
            .unwrap()
            .collect()
            .await
            .unwrap();
        for (k, v) in [(1, "a"), (1, "b"), (2, "c")] {
            ctx.sql(&format!("INSERT INTO t VALUES ({k}, '{v}')"))
                .await
                .unwrap()
                .collect()
                .await
                .unwrap();
        }
        let batches = ctx
            .sql("SELECT k, group_concat(v, '|') FROM t GROUP BY k ORDER BY k")
            .await
            .unwrap()
            .collect()
            .await
            .unwrap();
        let pretty = datafusion::arrow::util::pretty::pretty_format_batches(&batches)
            .unwrap()
            .to_string();
        assert!(pretty.contains("a|b"), "group 1 应拼出 a|b：\n{pretty}");
        assert!(pretty.contains("c"), "group 2 应有 c：\n{pretty}");
    }

    /// 原名 string_agg 不受别名注册影响（同一 UDF 双名可达）。
    #[tokio::test]
    async fn string_agg_still_works() {
        let ctx = datafusion::prelude::SessionContext::new();
        PksSessionContext::register_custom_functions(&ctx);
        ctx.sql("CREATE TABLE t2(k INT, v VARCHAR)")
            .await
            .unwrap()
            .collect()
            .await
            .unwrap();
        for (k, v) in [(1, "x"), (1, "y")] {
            ctx.sql(&format!("INSERT INTO t2 VALUES ({k}, '{v}')"))
                .await
                .unwrap()
                .collect()
                .await
                .unwrap();
        }
        let batches = ctx
            .sql("SELECT string_agg(v, '-') FROM t2 GROUP BY k")
            .await
            .unwrap()
            .collect()
            .await
            .unwrap();
        let pretty = datafusion::arrow::util::pretty::pretty_format_batches(&batches)
            .unwrap()
            .to_string();
        assert!(pretty.contains("x-y"), "string_agg 原名保持：\n{pretty}");
    }
}
