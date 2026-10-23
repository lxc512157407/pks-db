# plan63 批 C 交接文档 — PG jsonpath 函数面（jsonb_path_*）实现

> 2026-10-15 会话：研究 100% 完成、实现 0 行落盘时交接。新窗口凭本文档 + 同目录 cases 文件直接开写，**无需重做语料提取**。
> 材料二件：
> - 本文（设计决策 + 语义规则 + 实现步骤 + 风险）
> - `docs/plans/plan63-batchC-jsonpath-cases.txt`（语料全量契约，335 行：330 块的锚点行号 / 形态标签 / 真实期望）

## 1. 任务与语料规模

吸收 PG 回归语料 `corpus/pg-regress-slt-norm/jsonb_jsonpath.slt` 的 `jsonb_path_*` 函数面。

总量（2026-10-15 修正块解析器后口径，statement/query 块以 `;` 收尾、期望行以空行收尾）：
- query T **165** + statement error **69** + statement ok **75** = 309 块（jsonb_path_query / query_array / query_first / exists）
- jsonb_path_match **21** 块
- 合计 **330** 块。标签：NAMED=命名参数 / VARS=vars / DEEP=深形态 / SHALLOW=浅形态。

## 2. 已定案设计决策

1. 新文件 `crates/pks-sql-compat/src/jsonpath_functions.rs`。
2. **解析器 + 求值器 + PG jsonb 文本渲染器非门控**（serde_json 非可选依赖，`crates/pks-sql-compat/Cargo.toml:19`，float_roundtrip）；UDF 桥与构造函数 `#[cfg(feature = "datafusion-integration")]` 门控。`lib.rs` 模块声明**不带 cfg**（非门控面在纯 check 下也被编译覆盖），模块内照 `jsonb_functions.rs:688` 的 udf_impl mod 单独 cfg 布局。
3. 五个 UDF：`jsonb_path_query`(Utf8) / `jsonb_path_query_array`(Utf8) / `jsonb_path_query_first`(Utf8) / `jsonb_path_exists`(Boolean) / `jsonb_path_match`(Boolean)。return_type 按 name 推导照 `jsonb_functions.rs:723-730`；invoke_with_args 照 `jsonb_functions.rs:688-743` JsonUdf 范式。
4. **query 非 SRF 缺口**：DF 标量 UDF 单值返回。`select * from jsonb_path_query(...)`（~30 块）与多行展开（~20 块）无法满足 → UDF 返回首结果，plan63 登记"SRF 形态缺口"。
5. **算术用 i128 尾数+标度精确十进制，禁 f64**：`:1219` `-(2.5*2.5).floor() % 4.3` 期望 `-1.7`，f64 得 -1.7000000000000002。仓库无 rust_decimal（Cargo.toml 已核），自实现；% 取**截断余数**（符号随被除数：-6 % 4.3 = -1.7，非欧几里得 +2.6）。1e1000 级溢出面属深形态缺口不做。
6. **自写 PG jsonb 文本渲染器**：键序=长度优先再字节序（serde_json 默认 BTreeMap 纯字节序不等价、无 preserve_order feature），`", "` / `": "` 分隔；数字按标度尾数还原文本（2.5 不得出 2.5e0）。输出正确性全系于此，先行单测。
7. vars：`$var` 未定义 → **error，silent 不救**（`:2193/:2267/:2302/:2387`）；vars 非对象 `'1'` error（`:495`）、数组被包装 ok（`:500`）、嵌套 `$x.value`（`:527`）。
8. 命名参数（`silent => true` / `vars => '...'`）：sqlparser FunctionArg::Named 由转写层剥成位置值，剥参先例 `spatial_functions.rs:35-44 function_arg_expr`。UDF 侧按**值类型判别**第 3 参：bool→silent、Utf8→vars（语料两形态均有）。

## 3. 关键语义规则（锚点行号 = slt 文件行，期望值以 cases 文件为准）

### 3.1 lax / strict / silent
- lax：标量自动包装单元素容器（`:388`）、成员访问跳过非对象（`:341`）、越界/类型不符静默（`:372`）。
- strict：结构错即 error（`:104` 越界、`:229` 标量取键、`:284/:289/:294`、`:415`、`:436` 空数组 `$[last]`）。
- silent=>true 把 error 变空结果/NULL（`:109/:240/:440/:2237`）。
- `lax $[10000000000000000]`（`:124`，strict `:129`）**解析期**报错：下标整数超 i32::MAX，lax/strict/silent 都救不了。

### 3.2 路径元素
- `$[last]` / `$[last - 1]` / `$[0 to 10]` / `$[0,1]`（`:445-:475`）；下标算术小数截断（`:382` `2.5 - 1 to $.size() - 2`）；下标 `10 / 0` 除零 error（`:376`）。
- `$.**` 先序递归，**level 0 = 根本身**（`:577` 期望首项是整个文档）；`**{N}`/`**{N to M}`/`**{last}`/`**{3 to last}`=空（`:588-:621/:616`）；`**` + `.b` + filter 组合（`:626-:686`）。
- 常量路径：`'false'`→false（`:2197/:2272/:2392`）、`null.type()`→"null"（`:1194`）、`'123'.type()`→"number"（`:1204`）。

### 3.3 方法（浅形态必做面）
- `.type()`：null/boolean/number/string/array/object 六值（`:1174-:1239`）。
- `.size()`：数组→长度、非数组→1（lax 九元素矩阵 `:1254`）；strict 标量 error（`:1244`）、silent→NULL（`:1249`）。
- `.abs()/.floor()/.ceiling()` 链式（`:1267-:1303`；floor(-3.4)=-4、ceiling(-3.4)=-3）；非数值 error（`:1463-:1473`）、silent→NULL。
- 顶层比较谓词出 boolean/null：`$ > 1`→true（`:1084`）、`$ == "2"` 类型不符→null（`:1094`）、`($[*] > 2)` any-item 序列语义（`:1224/:1229`）。
- **三值空集规则**：lax 空集比较→false（`:1234` type→"boolean"）；strict 空集→null（`:1239` type→"null"）。

### 3.4 算术
- lax 单元素数组自动解包参与算术（`:1057` `$.a * 3`=6）；多元素 error（`:1074`）、silent→NULL（`:1079`）；一元负号逐元素映射多元素（`:1068` → -2,-3,-4）。
- **顶层算术序列惰性截断（PG 怪癖，先单点验证 `:1032` 再铺开）**：`+$` on `[1,"2",3]` silent→仅 `["1"]`——逐元素处理，遇 error（silent）截断剩余项；非 silent 整体 error（`:1012`）。
- 类型错：`$ + "2"`（`:997`）、`-$` on `"a"`（`:1007`）、`3 * $` 数组（`:1002`）；除零（`:982/:987/:992`）。

### 3.5 过滤器 `?( )`（批 C 最小面）
- 支持：`@` 当前元素、`@.key` 单级成员（`:2292`）、`op ∈ {== != < <= > >=}`、字面量、`$var`（`:2222/:2257/:2292`）、`== null`/`!= null`（`:555/:561`）、`&& || !` 与括号（`:807/:831` 三值真值表 9 行×2）。
- filter 逐项求谓词：**error 项 lax 丢弃不报**（`:970` 除零的 0 项被丢，其余 1,2,3 存活）、strict 报错；`is unknown` 捕获 error 项（`:977`→`["0"]`）属深形态可缓，但 lax 丢弃规则必须对。
- 后缀 filter：`$[*].a ? (@ == 1)`（`:2212/:2247/:2287`）。

### 3.6 五函数返回契约
- query_array：结果包 JSON 数组，空→`[]`（`:2217`）；strict 半路错→error（`:2202`）。
- query_first：首结果或 NULL（`:2242-:2272`）。
- exists：**存在性非真值**——常量 `'false'` 路径→t（`:2307`）；filter 无匹配→f（`:2297`）。
- match：bool→t/f（`:2312/:2317`）、null→NULL 且 ok（`:2322`）、数字/串/对象/数组→error（`:2332-:2347/:2367`）、silent 非 bool→NULL（`:2327`）、顶层谓词路径 `$[*].a > 1`（`:2382`）。

### 3.7 深形态缺口（批 C 不做，plan63 登记）
`.datetime()` 族（~80 块 `:1593-:2172`）、`.keyvalue()`（`:1327-:1353`，id=字节偏移需 PG 对齐）、`.double()/.bigint()/.decimal()` 转换（`:1368-:1460`）、`starts with` / `like_regex flag`（`:1493-:1588`）、`exists()` 谓词与 `is unknown`（`:756-:807`）、`$[last ? (...)]` 过滤下标（`:460-:470`）、`::jsonpath` cast（`:2172`）、SRF/多行形态（~50 块）。

## 4. 实现步骤（新窗口执行序）

1. **动文件前双查**：`git status --short` + `tasklist | grep cargo/rustc`。`crates/pks-datafusion/src/context/external.rs`（注册点）、`crates/pks-datafusion/src/router/route.rs`、`tests/slt_corpus_runner.rs` 是同事 WIP 脏文件——只追加自己的行，禁碰他人改动面；冲突直接上报不绕。
2. 写 `jsonpath_functions.rs`：解析器 → 求值器 → 渲染器 → UDF 桥，自下而上，每层可先落单测。
3. `lib.rs` 加 `pub mod jsonpath_functions;`（无 cfg，决策 2）。
4. `functions.rs` 加 5 个包装器（照 `:395-430` json 系列）。
5. `external.rs` 注册 5 UDF（追加，最小面）。
6. 编译门（内存核算先行：单 crate check 按 2-4GB + 3GB 余量，先查 free）：
   - `CARGO_BUILD_JOBS=4 cargo check -p pks-sql-compat --lib`（非门控面）
   - `CARGO_BUILD_JOBS=4 cargo check -p pks-sql-compat --lib --features datafusion-integration`（UDF 面）
   - 根包 `cargo check --lib`（若转写链引用）
7. A/B：jsonb_jsonpath.slt 过 slt_corpus_runner（跑法读该文件现状），浅形态全绿 + 深形态缺口对拍 plan63，数字给通过/总数口径。
8. plan63 补记（吸收范围/缺口/验证数字）；cases 文件保留作审计锚点。

## 5. 风险清单

- 三处同事 WIP（external.rs / route.rs / slt_corpus_runner.rs）：追加面最小化，动前 git status 复核；发现行粘连/他人半成品立即停手上报。
- 命名参数剥壳若不在转写层而在 route 计划层，UDF 会收到空参——先跑 `silent => true` 单点定位在哪层丢的，只补透传不改判定语义。
- `+$` 惰性截断（3.4）是 PG 怪癖：先对 `:1032` 单点验证再铺开。
- `%` 符号规则（截断余数）与除法标度对齐 PG numeric；i128 溢出回 error 不 panic。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-sql-compat/src/jsonpath_functions.rs:1`
  - `crates/pks-sql-compat/src/json_value_render.rs:8`
  - `crates/pks-sql-compat/src/functions.rs:13`
- **登记册 note**：研究完成、实现 0 行交接（语料 330 块契约在 plan63-batchC-jsonpath-cases.txt）；登记行系代录（同事提交被注册簿门拦，信息照抄文件头无增删） 研究完成+契约交接(实现0行移交plan65)
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

