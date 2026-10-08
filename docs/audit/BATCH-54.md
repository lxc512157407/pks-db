# BATCH-54 登记册（BATCH-53 backlog 首批清偿：InList 表达式元素 + CONV 大数 + group_concat 别名，2026-10-08）

- 基线：2026-10-08 晚工作区（BATCH-53 同日续作；约束=用户拍板"不重复造轮子 + 不与同事窗口重合"）
- 同事窗口勘察：pks-engine ALTER COLUMN TYPE（alter.rs/db_ddl.rs）+ 锁诊断（state_locks.rs）+ df_vectorop/vector_sql 向量 SQL——本批四文件与其零重叠，逐次动前复核

## 一、落地修复（3 项）

| 编号 | 定级 | 位置 | 现象 → 处置 | 不造轮子依据 | 回归 |
|------|------|------|------------|--------------|------|
| 54-🟠-1 | 🟠 | `crates/pks-datafusion/src/pks_provider/expr_eval.rs` InList 臂 | B44 挂账：`row_matches_expr` 元素只认 `Expr::Literal`，列/算术形态元素恒 false（宁不删）→ 非 Literal 元素经 **eval_expr_with_row 逐行求值**后同口径比较，求值失败按"该元素不命中"（保守不删不变）；Literal 快路径原样保留 | 复用同文件既有 `eval_expr_with_row`（UPDATE SET P3 逐行求值器），零新求值器 | inlist_regress_tests +3（算术元素/列引用元素/不可求值不 panic）= 6/6 |
| 54-🟠-2 | 🟠 | `crates/pks-sql-compat/src/math_functions/fn_tail.rs` conv 臂 + format_radix | B35 挂账：CONV 16 进制大数（>i64，如 FFFFFFFFFFFFFFFF=u64::MAX）溢出静默 NULL → `i64::from_str_radix` → **`i128`**（覆盖 64bit 无符号全域）；`format_radix` 同步泛化 i128（i128::MIN 负溢出 wrapping_neg 兜底） | 零新解析器，radix 面同一实现 | fn_tail_conv_tests +5（u64::MAX 双向/小值回归/负号/base36 直测）= 5/5 |
| 54-🟡-3 | 🟡 | `crates/pks-datafusion/src/context/external.rs` register_custom_functions | B35/36 挂账：group_concat 4 条 Invalid function → **DF 55 内置 `string_agg_udaf` 注册别名**（`with_aliases(["group_concat"])`），分隔符语义与 string_agg(expr, delim) 同构；原名不受影响 | **全仓零新聚合实现**——DF 55 自带 string_agg（registry 源码实锚 `string_agg.rs:48,182`），`with_aliases` 即官方别名机制 | group_concat_alias_tests +2 e2e（SQL 层 group_concat(v,'|') 拼出 a|b / string_agg 原名保持）= 2/2 |

修复代价合计：产品代码 +14 行（expr_eval 7 + fn_tail 4 + external 3），测试 +10 用例。

## 二、过程中的环境事实（留痕防复查）

- **`--all-features` 下 pks-datafusion 7 错误非本批引入**：全部位于 `external-tables` feature 门后（`external_register.rs`/`external_lifecycle.rs` 找不到 `parse_conn_str_params`/`test_postgres_connection` + DF54 `TableProvider`/DF55 `datafusion_catalog::table::TableProvider` 混型）——同事"外挂数据源从主链摘除、table-providers 0.13 钉 DF54"路线（Cargo.toml:33-34 注释自述）的半途态。默认 feature 与 `+sql-compat` 面全绿，本批验证均在绿面跑。
- **B49 幽灵行五连绿门禁的关联提示**：本批 54-1 修的 InList 元素面与 index/delete 语料同族，若门禁重跑前合入，建议核对 B48/49 harness 是否有列引用 IN 元素形态（此前被"宁不删"掩盖的空删可能转真删）。
- group_concat 注册位置在 `sql-compat` cfg 门内（MySQL 兼容面语义），纯 DF 部署不受影响。

## 三、BATCH-53 backlog 销账

- §五.6 函数长尾三项销账：group_concat ✅ / conv 大数 ✅ / InList（§五.3）✅
- 剩余排序不变：复合主键 > DF insert_into 判重 > 幽灵行门禁复跑 > UPDATE 视图 > tinyint 宽度 / mbrintersects / regexp / FROM_VECTOR / 哈希链 113

## 四、举一反三

- **"不重复造轮子"在本批的实测红利**：三项修复合计 14 行产品代码——每一项的"看起来要写个求值器/解析器/聚合函数"都因先找到既有实现而缩为一行接线（eval_expr_with_row / i128 / with_aliases）。后续 backlog 清偿建议保持"先 grep 仓内与 DF registry，再动手"的顺序。
- **feature 门是编译健康度的分形**：`--lib`（默认面）绿 ≠ `--all-features` 绿；本批两次被 all-features 的同事半途态挡住。建议各批册子的"回归验证"节显式标注**验证时用的 feature 组合**（本批起执行）。
