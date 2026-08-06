# AUDIT-REPORT: src/executor/select.rs

## 范围与基线

| 项目 | 内容 |
|---|---|
| 模块 | `src/executor/select.rs` |
| 文件 | `select.rs`(658L) |
| 总行数 | 658 |
| 审计方法 | 100% 源码精读 + AUDIT-SOP 12 类 + grep 全调用点核验 |
| 调用点核验 | `execute_select` → dispatch.rs:261 / `execute_select_joined` → compound/join.rs:38,140 / aggregate/mod.rs:67 / `try_pk_short_circuit` → select.rs:58 / `probe_gsi` → select.rs:69 / `scan_filtered_optimized` → select.rs:196 / `post_process_select` → select.rs:86 — 全部存活 |

## 调用点核验

```text
execute_select (pub)
└── src/executor/dispatch.rs:261  (DsqpOperation::Select)

execute_select_joined (pub)
├── src/executor/select.rs:55     (JOIN 检测)
├── src/executor/compound/join.rs:38,140  (复合 JOIN)
└── src/executor/aggregate/mod.rs:67      (聚合 JOIN)

try_pk_short_circuit
└── src/executor/select.rs:58     (主键点查短路)

probe_gsi
└── src/executor/select.rs:69     (GSI 点查短路)

scan_filtered_optimized
└── src/executor/select.rs:196   (filter_optimizer 区域裁剪)

post_process_select
└── src/executor/select.rs:86    (排序 → 投影/安全 → distinct → 分页)
```

## 审计发现

### 🟡-1 复合查询与 JOIN 跳过读锁（脏读风险）

- **文件**: `select.rs:41-47`
- **代码**:
  ```rust
  let _select_read_guard = if self.has_compound_filters(&req.filters)
      || !self.detect_join_tables(req).is_empty()
  {
      None  // 不加锁
  } else {
      self.acquire_read_lock(&req.table, req.transaction_id())?
  };
  ```
- **问题**: `$or/$and/$not` 复合查询和多表 JOIN 不获取表级读锁。注释承认"多表一致性属 Repeatable Read 范畴，后续项"，但未量化风险等级。在表级 2PL 架构下，这意味着：
  - 复合查询期间若另一事务对任一涉及表执行写操作，SELECT 可能读到未提交的脏数据（若存储层无 MVCC）
  - JOIN 的两张表可能分别处于不一致状态
- **AUDIT-SOP 归类**: Logic-right, Physics-wrong（锁设计正确但执行路径遗漏）
- **影响**: 脏读/不可重复读；若 JOIN 的左表在右表扫描期间被修改，结果集是时空混合产物
- **建议**: 对复合查询增加 `self.tables_in_filters(&req.filters)` 逐表读锁（死锁风险可控，因读取阶段不持有写锁）；对 JOIN 增加 `acquire_read_lock` 按 `detect_join_tables` 顺序获取（与写锁获取顺序一致可避免死锁）

### 🟡-2 build_region_filter_context 丢弃 ZoneMap 元数据

- **文件**: `select.rs:491-498`
- **代码**:
  ```rust
  let zm = ZoneMap {
      min: min.map(ColumnValue::F64).unwrap_or(ColumnValue::Null),
      max: max.map(ColumnValue::F64).unwrap_or(ColumnValue::Null),
      null_count: 0,       // ← 硬编码
      distinct_count: 0,   // ← 硬编码
  };
  ```
- **问题**: `SealedRegionMeta::field_ranges` 仅提供 `(min, max)` 范围，不包含 `null_count` 和 `distinct_count`。`build_region_filter_context` 将后两者硬编码为 0，FilterOptimizer 无法利用空值率或基数选择性做更精细裁剪。
- **AUDIT-SOP 归类**: Logic-right, Physics-wrong（有元数据位置但不填充）
- **影响**: FilterOptimizer 的裁剪决策基于不完整的统计信息，可能保留本可裁剪的 Region（如 `null_count=100%` 的列仍被扫描）
- **建议**: 在 `SealedRegionMeta` 中增加 `field_null_counts` 和 `field_distinct_counts` 字段，写路径（compact/rotate）填充；或暂时移除 `null_count`/`distinct_count` 字段避免误导

### 🟡-3 max_scan_rows 为用户可控参数，DoS 保护强度依赖配置

- **文件**: `select.rs:76-83`
- **代码**:
  ```rust
  if rows.len() as u64 > self.max_scan_rows {
      return Err(crate::error::PksError::CapacityExceeded(...));
  }
  ```
- **问题**: `max_scan_rows` 是 `DsqpExecutor` 实例字段，由 `builder.rs` / `config.rs` 从用户配置解析。若配置为 `u64::MAX`（默认值未验证），扫描预算无限大，聚合炸弹（如 `SELECT COUNT(*) FROM huge_table`）仍可耗尽 CPU。
- **AUDIT-SOP 归类**: Logic-right, Physics-wrong（保护机制存在但强度可配置为无效值）
- **影响**: 低配部署或错误配置下，DoS 保护形同虚设
- **建议**: `max_scan_rows` 增加硬上限（如 `min(config_value, HARD_CAP = 10_000_000)`），防止配置错误导致无保护

### 🟡-4 fetch_rows 三路分支的 need_projection 标记不一致

- **文件**: `select.rs:168-209`
- **代码**:
  ```rust
  (true, Some(fields)) => {
      let rows = self.storage.scan_projected(&req.table, fields)?;
      Ok((rows, false))  // ← need_projection = false
  }
  (false, _) if plan.fast_path => {
      Ok((self.storage.scan_filtered(&req.table, filters)?, true))  // ← true
  }
  (false, _) => {
      match self.scan_filtered_optimized(req, filters) {
          Ok(rows) => Ok((rows, true)),
          Err(e) => { ... Ok((self.storage.scan_filtered(...)?, true)) }
      }
  }
  _ => Ok((self.execute_filtered_scan(req)?, true))
  ```
- **问题**: `scan_projected` 返回 `(rows, false)` 表示存储层已按 `fields` 投影，无需 executor 再投影。但 `scan_filtered` 和 `scan_filtered_optimized` 返回完整行（`need_projection = true`），依赖 `post_process_select` 中的 `apply_projection` 做最终投影。若 `scan_projected` 和 `apply_projection` 的投影逻辑不一致（如 `field_list` 包含不存在的字段），可能导致列缺失或多余列。
- **AUDIT-SOP 归类**: Logic-right, boundary-wrong（投影语义在两层间传递依赖约定）
- **影响**: 边缘情况下 `SELECT a, b FROM t` 可能返回 `{a, b, c}`（若 `scan_projected` 失败回退到全量扫描但 `need_projection` 未更新）
- **建议**: `scan_projected` 失败时（如存储层不支持投影下推），应回退到 `scan_filtered` 并设 `need_projection = true`；或在 `post_process_select` 中无条件执行轻量投影（只取 `field_list` 中的列，不重新计算表达式）

## 安全扫描（12 类）

| 类别 | 状态 | 说明 |
|---|---|---|
| 1. Use-after-free | ✅ 无 | 无 unsafe / 裸指针 |
| 2. Logic-right, Physics-wrong | 🟡 🟡-1/🟡-2 | 复合查询无读锁 / ZoneMap 元数据缺失 |
| 3. Built-but-not-wired | ✅ 无 | try_pk_short_circuit / probe_gsi / scan_filtered_optimized 全部接入 |
| 4. Fail-open | ✅ 无 | CapacityExceeded 明确拒绝 |
| 5. Hash collision | ✅ 无 | dedup_128bit 128-bit SipHash 碰撞概率 ≈ 2^-128 |
| 6. Fire-and-forget | ✅ 无 | 同步返回 |
| 7. TOCTOU | ✅ 无 | PK/GSI 短路均有 filter_rows 二次校验 |
| 8. Resume/Checkpoint | N/A | 无状态查询 |
| 9. Comment deception | ✅ 无 | 注释准确描述锁跳过原因 |
| 10. Injection surface | ✅ 无 | 字段名仅用于匹配 |
| 11. Dead code with bugs | ✅ 无 | 所有方法均被 dispatch 调用 |
| 12. Resource/Cache lifecycle | 🟡 🟡-3 | max_scan_rows 配置可绕过 |

## 结论

`select.rs` 的 SELECT 执行路径设计成熟，包含 PK 短路、GSI 点查、FilterOptimizer 区域裁剪、生成 fencing 等多层优化，且 🟡-4 PK/GSI 二次校验是安全修复的好范例。主要风险是 **复合查询/JOIN 的脏读窗口**（🟡-1）和 **ZoneMap 元数据不完整**（🟡-2）。`max_scan_rows` 的可配置绕过（🟡-3）是配置级风险。

**建议修复优先级**: 🟡-1 > 🟡-2 > 🟡-3 > 🟡-4
