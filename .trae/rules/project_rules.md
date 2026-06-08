# PKS-DB 项目核心规则

## PAX 数据流模式（核心方法论，必须遵守）

PKS-DB 使用 PAX (Partition Attributes Across) 混合存储格式，数据流遵循固定模式：

```
写入路径：Row → Buffer（行格式，快写） → 满了旋转 → ColumnBlock（列格式，存储）
读取路径：ColumnBlock → 列式处理（快读，cache 友好） → 旋转成 Row → 返回给调用方
```

### 关键原则

1. **写时行格式**：insert 时以 `HashMap<String, Value>` 行格式写入 buffer，快
2. **攒满旋转**：buffer 满 1024 行后，`rotate_from_rows` 一次性转成列式 PaxBlock
3. **读时列格式**：所有扫描/过滤/投影操作都在列格式上进行，逐列处理
4. **最终旋转成行**：处理完成后，列数据直接旋转成 Row 返回给调用方

### 禁止的操作模式

- ❌ 在过滤/处理过程中逐行组装 Row（这是行式数据库思维）
- ❌ 先收集到中间 Vec<CompactValue> 再组装成 Row（多余的中间分配）
- ❌ get_row() 在循环中被大量调用（每次调用都分配 SmallVec + Arc）

### 正确的操作模式

- ✅ 列级过滤：逐列检查条件，构建匹配位图
- ✅ 列级投影：只读需要的列，跳过不需要的列
- ✅ 直接旋转：匹配的 offset 直接从列数据旋转成 Row，零中间分配
- ✅ 批量处理：按列批量操作，不是按行逐条操作

### scan_filtered 正确实现模式

```rust
// 正确：列级过滤 → 直接旋转成行
for offset in 0..block.row_count {
    // 1. 检查过滤条件（列级比较）
    let matched = filter_cols.iter().all(|(col_idx, _, filter_cv)| {
        block.columns[*col_idx].data[offset] == *filter_cv
    });
    // 2. 匹配时直接旋转成行（列 → 行，零中间分配）
    if matched {
        let key = block.keys[offset];
        let mut values = SmallVec::new();
        for col in &block.columns {
            values.push(column_value_to_compact(&col.data[offset]));
        }
        rows.push(Row { key, field_names, values });
    }
}

// 错误：逐行组装（行式思维）
for offset in 0..block.row_count {
    if matched {
        rows.push(block.get_row(offset)); // ❌ 每次都分配
    }
}
```

## 双引擎架构

- **Bitcask 引擎**：OLTP 点查，27ns，行式存储
- **PAX 引擎**：OLAP 扫描，列式存储，Aeris Filter 优化
- 按表选择引擎，不混合使用

## 测试规范

- 运行测试：`cargo test --lib <module_name>`
- 运行 benchmark：`cargo bench --bench pax_benchmark`
- 编译检查：`cargo check --lib`
