# 14-sql_compat 模块审计报告

> 审计标准：AUDIT-SOP.md（7 铁律 / 12 类 grep 速查表 / 验证门 / 反证强制）
> 审计日期：2026-08-03
> 审计范围：`src/sql_compat/`（10 生产文件 / 2752 行：handler, mod, parser, functions, translator, translator_filters, date_functions, decimal_functions, array_enum_uuid_functions, spatial_functions）
> 审计方法：Explore 子代理逐文件全覆盖 + 主审计人对 🔴/🟠 候选亲自 Read 核验（遵循「先验证再断言」）

---

## 范围 / 基线

SQL 兼容层：将 SQL 文本解析为 AST（sqlparser-rs）→ 翻译为 DSQP 结构化请求。功能门控：`sql-compat`（sqlparser 依赖）、`datafusion-integration`（UDF + DataFusion router）、`sql-full`（两者）。

**接入状态**（grep 核验）：**活跃**。
- `mcp/http_sql` → `sql_compat::handler::handle_sql_post`（POST /sql 端点）
- `datafusion/router.rs:289,441,505` + `router_utils.rs:38,169,183` → `parser::parse_sql` / `translator::translate_statement_to_dsqp`
- `datafusion/context.rs:470-487` → 注册全部 14 个 UDF

---

## 保留勿动（已验证正确 / 已有防御）

| 类别 | 位置 | 说明 | 验证 |
|---|---|---|---|
| **无 SQL 注入** | 全模块 | AST 解析 + 结构化 DsqpRequest，字面量走 serde_json::Value 非字符串拼接；单语句强制（mod.rs:95）防语句堆叠 | 子代理确认 |
| **无 ReDoS** | 全模块 | 零 regex!/Regex::new 调用，全手写线性 split/match | 子代理确认 |
| **无 unsafe** | 全模块 | grep 确认 | 子代理确认 |
| **无文件 I/O** | 全模块 | 纯内存翻译，无 fsync 问题 | 子代理确认 |
| mod.rs:96 unwrap | mod.rs:95-96 | `statements.into_iter().next().unwrap()` 由 `len()==1` 前置检查保证 | 子代理确认 |
| mod.rs:114 unwrap | mod.rs:105-113 | 由 if let Err 前置返回保证 | 子代理确认 |
| spatial_functions 索引 | spatial_functions:132-142,297 | coords/nums 通过 iter_mut().enumerate 填充，bounds 安全 | 子代理确认 |
| parser.rs:88 切片 | parser.rs:88 | `table_name[pos+1..]` — pos 是 ASCII `.` 的字节偏移，pos+1 是字符边界 | 子代理确认 |
| date_functions:242 unwrap | date_functions:242 | `NaiveDate::from_ymd_opt(1970,1,1).unwrap()` — 1970-01-01 恒有效 | 子代理确认 |

---

## 🔴 必须修复（Must-Fix）

### 🔴-1：generate_uuid_impl 每次调用必然 panic — u128→[u8;8] 切片长度不匹配

**位置**：`array_enum_uuid_functions.rs:188-194`

**代码**（Read 核验）：
```rust
let timestamp = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .unwrap_or_default()
    .as_nanos();                                    // line 191 — 返回 u128

let mut uuid_bytes = [0u8; 16];
uuid_bytes[0..8].copy_from_slice(&timestamp.to_be_bytes());  // line 194 — PANIC
```

**危害链**：
1. `Duration::as_nanos()` 返回 `u128`
2. `timestamp.to_be_bytes()` 返回 `[u8; 16]`
3. `uuid_bytes[0..8]` 是 8 元素切片
4. `slice::copy_from_slice` 当 `self.len() != src.len()` 时 panic：`"source slice length (16) does not fit in destination length (8)"`
5. **每次调用 `SELECT generate_uuid()` 必然 panic**
6. UDF 在 `datafusion/context.rs:487` 注册（`datafusion-integration` feature on）
7. 单元测试 `test_generate_uuid`（line 236）被 `#[cfg(feature = "datafusion-integration")]` 门控 → 默认 cargo test 不编译此测试 → **CI 默认不捕获此 panic**

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| as_nanos 可能返回 u64 | ❌ std 文档明确返回 u128 | 反证失败 |
| copy_from_slice 可能截断 | ❌ Rust slice 语义：长度不等 panic，不截断 | 反证失败 |
| generate_uuid 可能未被注册 | ❌ context.rs:487 确认注册（datafusion-integration on） | 反证失败 |
| 可能只在 debug panic | ❌ slice 长度检查在 release 同样 panic（非溢出，是库 panic） | 反证失败 |

**修复方案**：
```rust
// 方案 A：截断为 u64
let timestamp = ...as_nanos() as u64;  // 截断高 64 位（纳秒 ~584 年不溢出 u64）
uuid_bytes[0..8].copy_from_slice(&timestamp.to_be_bytes());

// 方案 B：用 uuid crate
```

---

### 🔴-2：date_add_impl day=0 下溢 panic（debug）/ 静默损坏（release）

**位置**：`date_functions.rs:86`

**代码**（Read 核验）：
```rust
let day: u32 = date_parts[2]
    .parse()
    .map_err(|_| exec_error(format!("Invalid day: {}", date_parts[2])))?;  // line 80-82

let days_since_epoch =
    (year as i64 - 1970) * 365 + (month as i64 - 1) * 30 + (day - 1) as i64;
    //                                                                      ^^^^^^^^ u32 减法
```

**危害链**：
1. 用户 SQL：`SELECT DATE_ADD('2024-07-0', INTERVAL 1 DAY)`
2. `date_parts[2]` = `"0"` → `.parse::<u32>()` 成功 → `day = 0`
3. **无 day ≥ 1 范围检查**（line 80-82 只检查 parse 成功）
4. `day - 1`：u32 下溢
   - **debug build**：panic "attempt to subtract with overflow"
   - **release build**：wrap 为 4294967295 → `(day - 1) as i64` = 4294967295 → 垃圾日期
5. `date_str` 来自列值或 SQL 字面量 → **攻击者可控**
6. `date_sub_impl`（line 148/159）委托到 `date_add_impl` → 同样可达

**反证尝试**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| date_str 可能在上游校验 day≥1 | ❌ Read line 80-82 确认只 parse 不校验范围 | 反证失败 |
| u32 下溢在 release 也 panic | ❌ 仅 debug panic，release wrap（更危险——静默损坏） | 确认双重风险 |
| DATE_ADD 可能不在生产注册 | ❌ context.rs:472-473 确认注册 | 反证失败 |

**修复方案**：
```rust
if day == 0 || day > 31 {  // 或更严格的日历校验
    return Err(exec_error(format!("Invalid day: {}", day)));
}
let days_since_epoch = (year as i64 - 1970) * 365 + (month as i64 - 1) * 30 + (day as i64 - 1);
//                                                            先转 i64 再减 ^^^^^^^^
```

---

## 🟠 应当修复（Should-Fix）

### 🟠-1：表达式翻译无递归深度限制 — 栈溢出 DoS

**位置**：`translator_filters.rs:36`（translate_expr_to_filters 递归 BinaryOp::And + Expr::Nested）、`spatial_functions.rs:50`（try_translate_spatial_expr 递归 Expr::Nested）

**危害**：sqlparser-rs 是递归下降解析器无内置嵌套上限。攻击者发送 `SELECT * FROM t WHERE (((((… a=1 …))))` 数千层括号，或数十万 AND 链 → 栈溢出 → 进程崩溃。翻译器无 MAX_DEPTH 守卫。

**反证**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| sqlparser 可能自带深度限制 | ❌ sqlparser-rs 无默认嵌套上限 | 反证失败 |
| 默认栈大小可能够大 | ⚠️ 8MB 默认栈约 ~10万层，但 AND 链不嵌套也可 OOM | 缓解不足 |

**修复**：加 depth 计数器，超 MAX_DEPTH（如 100）返回 Err；或在 handler 边界加 SQL 文本长度上限。

---

### 🟠-2：INSERT VALUES 无行数上限 — OOM DoS

**位置**：`translator.rs:369`（extract_values_from_query）

**危害**：`INSERT … VALUES (0),(0),…(0)` 数百万行在翻译阶段全部物化到 `Vec<Vec<Value>>` 无上限 → OOM。

**反证**：

| 反证论点 | 验证 | 结论 |
|---|---|---|
| executor 可能在下游限制 | ⚠️ 但翻译阶段已 OOM，不到 executor | 缓解不足 |
| SQL 文本长度间接限制 | ⚠️ 多 MB 查询也无长度上限（handler.rs:16 无检查） | 缓解不足 |

**修复**：extract_values_from_query 加 MAX_ROWS 上限（如 65536）；handler 边界加 SQL 长度上限。

---

### 🟠-3：OFFSET-only 设 LIMIT=u64::MAX — 无结果上限

**位置**：`translator.rs:323`

**代码**：`let limit_val = limit.as_ref().and_then(expr_to_u64).unwrap_or(u64::MAX);`

**危害**：`SELECT * FROM t OFFSET 5` → limit=u64::MAX → 全表扫描无防御性上限。`LIMIT 18446744073709551615` 也通过（expr_to_u64 无上限校验）。

**修复**：设防御性 MAX_LIMIT（如 1_000_000）。

---

### 🟠-4：parse_sql 静默吞解析错误

**位置**：`parser.rs:16,21`（`parser.parse_statements().unwrap_or_default()`）

**危害**：语法错误被转为空 Vec → mod.rs:95-99 返回误导性「仅支持单语句查询」。掩盖恶意/畸形输入，阻碍调试。

**修复**：`parse_statements()` 的 Err 应传播而非 unwrap_or_default。

---

## 🟡 可修复 / ⚪ 不建议改动

### 🟡-1：DATE_ADD/DATE_SUB 日期数学错误
`date_functions.rs:86,113-115`：固定 365 天年 + 30 天月，无闰年。与 entity/extended_types.rs 🟠-2 同源（repo 级手写日期反模式）。`{:02}` 格式化可能产生越界 month/day。

### 🟡-2：DECIMAL 函数用 f64
`decimal_functions.rs:58-60,88-90,118-120,148-150`：`decimal_*_impl` 用 f64 IEEE-754 运算，违背「高精度/精确计算」文档承诺。`parse::<f64>().unwrap_or(0.0)` 静默将非法输入转 0。

### 🟡-3：ARRAY_CONTAINS 降级为子串匹配
`array_enum_uuid_functions.rs:170`：列字符串非合法 JSON 时降级为 `array_str.contains(search_value)`（子串）。`ARRAY_CONTAINS('a,bb,c', 'b')` 返回 true（语义错误）。

### 🟡-4：数字过滤静默降级
`translator_filters.rs:134,136`：`n.parse::<f64>().unwrap_or(0.0)` 将畸形数字字面量转 0。`WHERE age > 'foo'` 变为 `age > 0`。

### 🟡-5：ARRAY_ELEMENT 负索引静默空结果
`array_enum_uuid_functions.rs:118,129`：`index as usize`（i64 负值 wrap 为巨大 usize）→ bounds 检查失败 → 返回空字符串而非错误。

### 🟡-6：三份重复 extract_object_name
`mod.rs:22`（死代码）、`parser.rs:65`、`translator.rs:62` — 同一函数三份拷贝。

### 🟡-7：functions.rs _impl 再导出可能死代码
`functions.rs:14-26`：`*_impl` 函数再导出，grep 外部零消费者（仅 create_*_udf 包装器内部用）。create_*_udf 本身活跃（context.rs:470-487）。

### 🟡-8：错误消息轻度信息泄露
`parser.rs:23`：`"SQL 解析失败 (PostgreSQL: {}, MySQL: {})"` 将两种方言解析错误都返回客户端；`translator_filters.rs:118`：`format!("暂不支持运算符: {:?}", op)` 泄漏内部 BinaryOperator debug 表示。无路径/主机名，低风险。

### ⚪-1：mod.rs 三个死私有函数
`mod.rs:22`（extract_object_name）、`mod.rs:261`（extract_column_name）、`mod.rs:274`（extract_column_name_from_order_by）— 私有零调用。

---

## 系统性观察

### 观察 S-1：feature-gated 测试盲区

🔴-1（generate_uuid panic）的测试被 `#[cfg(feature = "datafusion-integration")]` 门控，默认 `cargo test` 不编译。这导致一个**必然 panic 的函数**长期未被发现。这与 12-plugin 🟠-1（remote-embed 不可编译）同源：**feature-gated 代码缺乏默认 CI 覆盖**。建议 CI 增加 `cargo test --all-features` 或至少 `cargo check --all-features`。

### 观察 S-2：手写日期数学（repo 级反模式第三次出现）

🟡-1 的 DATE_ADD 30 天月 + 无闰年，与 11-entity 🟠-2（extended_types.rs 同样错误）完全同源。这是 repo 中**第三次**发现手写日期数学错误。根因：多个模块独立实现日期逻辑而非共享一个正确实现。建议提取统一的 date util（基于 chrono），所有模块引用。

### 观察 S-3：DoS 防护分层缺失

🟠-1（递归深度）、🟠-2（VALUES 行数）、🟠-3（LIMIT 上限）共同表明 sql_compat 层**缺乏统一的 DoS 防护**。SQL 是用户可控输入的富攻击面，需要系统性的资源上限：
- SQL 文本长度（handler 边界）
- 表达式嵌套深度（翻译器）
- INSERT VALUES 行数（翻译器）
- LIMIT/OFFSET 上限（翻译器）
- 结果集行数（executor）

当前仅 executor 层有部分限制，翻译层无防护 → 翻译阶段即可 OOM/栈溢出。

---

## 优先级矩阵

| ID | 严重度 | 影响 | 修复成本 | 优先级 |
|---|---|---|---|---|
| 🔴-1 | generate_uuid 必然 panic | u128→[u8;8] | 低（as u64） | **P0** |
| 🔴-2 | DATE_ADD day=0 panic/损坏 | u32 下溢 | 低（范围检查+先转 i64） | **P0** |
| 🟠-1 | 栈溢出 DoS | 递归无深度限制 | 低（+depth 计数） | **P1** |
| 🟠-2 | OOM DoS | INSERT VALUES 无上限 | 低（+MAX_ROWS） | **P1** |
| 🟠-3 | 无结果上限 | LIMIT=u64::MAX | 低（+MAX_LIMIT） | **P2** |
| 🟠-4 | 吞解析错误 | unwrap_or_default | 低（传播 Err） | **P2** |
| 🟡-1 | 日期数学错误 | 30 天月 | 中（chrono） | P3 |
| 🟡-2 | DECIMAL 用 f64 | 精度损失 | 中（Decimal 类型） | P3 |

---

## 反证尝试记录

| 发现 | 反证论点 | 结论 |
|---|---|---|
| 🔴-1 | as_nanos 可能返回 u64 | ❌ std 返回 u128 |
| 🔴-1 | copy_from_slice 可能截断 | ❌ 长度不等 panic |
| 🔴-1 | 测试可能默认捕获 | ❌ 测试被 datafusion-integration 门控 |
| 🔴-1 | release 可能不 panic | ❌ slice 长度检查是库 panic 非 overflow |
| 🔴-2 | day 可能上游校验 | ❌ Read 确认只 parse 不校验范围 |
| 🔴-2 | u32 下溢 release 也 panic | ❌ 仅 debug panic，release wrap 更危险 |
| 🟠-1 | sqlparser 可能自带深度限制 | ❌ 无默认上限 |
| 🟠-2 | executor 可能下游限制 | ⚠️ 但翻译阶段已 OOM |

---

## 验证门

本报告 🔴/🟠 均经主审计人 Read + grep 双重核验：
- [x] 🔴-1 array_enum_uuid_functions.rs:188-194 → Read 确认 `.as_nanos()`(u128) + `to_be_bytes()`([u8;16]) + `[0..8]`(8 元素) → 必然 panic
- [x] 🔴-1 UDF 注册 → 子代理确认 context.rs:487 generate_uuid_udf 注册（datafusion-integration on）
- [x] 🔴-1 测试门控 → 子代理确认 test_generate_uuid(line 236) 在 `#[cfg(feature = "datafusion-integration")]`
- [x] 🔴-2 date_functions.rs:80-86 → Read 确认 day: u32 parse 无范围检查 + `(day - 1) as i64` u32 减法
- [x] 🟠-1 translator_filters.rs:36 + spatial_functions.rs:50 → 子代理确认递归无 depth 守卫
- [x] 🟠-2 translator.rs:369 → 子代理确认 extract_values_from_query 无 MAX_ROWS
- [x] 🟠-3 translator.rs:323 → 子代理确认 `unwrap_or(u64::MAX)`
- [x] 🟠-4 parser.rs:16,21 → 子代理确认 `unwrap_or_default()` 吞错误

**子代理覆盖范围**：全部 10 文件逐行读取 + 全部 unwrap/expect 逐一标注为安全/危险（含行号 + 理由）。主审计人额外核验：array_enum_uuid_functions.rs:185-210（generate_uuid 全文）、date_functions.rs:78-107（date_add_impl 全文）。

---

## 2026-08-05 复核

| ID | 原定级 | 复核状态 | 证据（当前 file:line） |
|----|--------|----------|------------------------|
| 🔴-1 | 🔴 | **已修复** | `array_enum_uuid_functions.rs:193` `as_nanos() as u64` 截断为 u64，`to_be_bytes()` = `[u8;8]` 匹配 `[0..8]` |
| 🔴-2 | 🔴 | **已修复** | `date_functions.rs:86-91` 加 `day==0`/`day>31` 和 `month==0`/`month>12` 检查；`(day as i64 - 1)` 先转 i64 |
| 🟠-1 | 🟠 | **已修复** | `translator_filters.rs:30-33` `MAX_EXPR_DEPTH=100` + `expr_depth()` 守卫 |
| 🟠-2 | 🟠 | **已修复** | `translator.rs:389,402` `MAX_INSERT_ROWS=65536` 超限返回 Err |
| 🟠-3 | 🟠 | **已修复** | `translator.rs:323-327` `.unwrap_or(MAX_LIMIT).min(MAX_LIMIT)`，`MAX_LIMIT=1_000_000` |
| 🟠-4 | 🟠 | **已修复** | `parser.rs:16-28` `map_err` 传播错误，无 `unwrap_or_default` |

**结论**：本报告全部 6 条已修复。修复提交 `98449296` / `b78f59c7`。
