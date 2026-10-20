# BATCH-96：collate.windows.win1252 "挂死"根因——temporal 改写器非 ASCII 字符边界 panic

> 2026-10-20 晚。BATCH-93 §八.1 登记的"挂死文件"（60s 硬杀 + 8.5GB 驻留 +
> runner 遗失，全量跑长期 `SLT_SKIP_FILES` 排除）**不是死循环也不是写路径
> 阻塞**：是日期批新代码 `rewrite_temporal_special::strip_kw` 对非 ASCII
> 文本按字节 `split_at` 的 **char-boundary panic**。worker panic 后不发送
> 结果 → 看门狗 60s 超时 → 记账为"硬杀挂死"。修复后同一文件 **1.1s**
> 跑完（62 query / pass 47，75.8%），重转版语料 67 query / pass 47
> （70.1%），全程无 panic/超时。

## 一、现象与误判

BATCH-93 §八 实测记录：`collate.windows.win1252.slt` 单语句 >60s 被
`STMT_TIMEOUT_SECS=60` 硬杀，runner 随后丢失（`file_runner_lost`），进程
驻留 8.5GB，当日全批止步 19~95 文件；处置为永久 skip 该文件。当时的
归因候选是"同步物化不可取消 / 写路径阻塞 / 死循环"。

**误判点**：`apply_record` 在硬杀池的 worker OS 线程里执行，panic 只会
杀死该 worker 线程（`slt-hardkill-pool`），主看门狗看不到 panic，只看到
通道没有 send → 到 60s 记超时。表象与"卡死"完全同形，但根因是崩溃。

## 二、复现与隔离

1. 把 HEAD 版语料整文件复制为独立探针（`target/probe_collate_full.slt`，
   不写 corpus/），带 `RUST_BACKTRACE=1` 跑：
   ```
   thread 'slt-hardkill-pool' panicked at core/src/str/mod.rs:846:
   end byte index 51 is not a char boundary; it is inside '�' (bytes 50..53)
   ```
2. 栈顶定位：
   ```
   pks_sql_compat::parser::rewrite_temporal_special::strip_kw
       at crates/pks-sql-compat/src/parser/rewrite_temporal_special.rs:73
   pks_sql_compat::parser::parse_sql::parse_sql
   pks_datafusion::router::apis::execute
   ```
3. 触发语句（ledger 记录的行号在预处理后为 59）：
   `INSERT INTO collate_test1 VALUES (1, 'abc'), (2, '�bc'), (3, 'bbc'), (4, 'ABC');`
   —— win1252 → UTF-8 转换留下的 U+FFFD 替换字符（3 字节）。

## 三、根因

`strip_kw` 判断前缀是否以 `date`/`timestamptz` 等关键字结尾：

```rust
let (head, tail) = t.split_at(t.len() - kw.len());
```

`t.len() - kw.len()` 是**字节偏移**，未校验是否落在 UTF-8 字符边界。
前缀中 U+FFFD（3 字节）正好跨在该偏移上时 panic。日期批的改写器对
**每条 SQL** 都执行（`parse_sql` 入口），因此任何含非 ASCII 文本的语句
在特定对齐下都会崩——不只这个文件。

## 四、修法

```rust
let cut = t.len() - kw.len();
if !t.is_char_boundary(cut) {
    return None;
}
let (head, tail) = t.split_at(cut);
```

非字符边界 = 不可能以该 ASCII 关键字结尾，`None` 是**语义正确**的结论，
不是兜底。ASCII 路径行为零变化。新增回归测试
`replacement_char_at_suffix_boundary_does_not_panic`（U+FFFD 实锚语句）。

## 五、验证

| 口径 | 修复前 | 修复后 |
|---|---|---|
| HEAD 内容整文件 | worker panic → 60s 硬杀 → `file_runner_lost`，0 statement 完成 | **1.1s**，62 query / pass 47（75.8%）/ mm 8 / exec_err 7；66 statement |
| 当前工作区重转版 | 同族 panic 风险 | 67 query / pass 47（70.1%）/ mm 10 / exec_err 10；61 statement |
| 模块单测 | — | `rewrite_temporal_special` **18/18** 绿（含新增非 ASCII 回归） |

无 `stmt_timeout_hard` / `file_runner_lost` 记录，进程内存正常。

## 六、影响

1. 该文件此前从 v16/B94 等所有基线中被 skip——其 **62~67 query 从未计入**
   分母。修复后全量跑可移除 `SLT_SKIP_FILES=collate.windows.win1252.slt`；
   按当前语料实测贡献 47 pass。
2. 修复面覆盖**整条 SQL 解析链**：日期批改写器对每条语句生效，非 ASCII
   输入（中文/emoji/win1252 残留）的崩溃风险清零。
3. 8.5GB 驻留是 panic 后进程状态与既有语料负载的下游现象，修复后不再出现。

## 七、归属说明（跨窗口）

`rewrite_temporal_special.rs` 是日期批窗口的**未跟踪 WIP**（2026-10-20
19:53 仍在编辑）。按"发现即修"做最小手术：只加字符边界守卫 + 一条回归
测试，不动其余逻辑。若该窗口后续重构 `strip_kw`，保留该守卫与测试即可。

## 八、改动与复验

- `crates/pks-sql-compat/src/parser/rewrite_temporal_special.rs`：
  `strip_kw` char-boundary 守卫；回归测试 1 条。
- 探针（不入库）：`target/probe_collate_full.slt`（HEAD 内容副本）。

```bash
# 模块单测（18 条，含非 ASCII 回归）
CARGO_BUILD_JOBS=4 cargo test -p pks-sql-compat --features sql-compat --lib \
  rewrite_temporal_special -- --test-threads=2

# 整文件回归（不再需要 skip）
SLT_BOOL_STYLE=tf SLT_CORPUS_DIR=corpus/pg-regress-slt \
SLT_FILES=collate.windows.win1252.slt SLT_SHARED_CATALOG=1 \
SLT_LEDGER_DIR=target/slt-ledger-probe-collate-wt \
CARGO_BUILD_JOBS=4 cargo test --test slt_corpus_runner --features sql-full \
  -- --test-threads=1 --nocapture
```

## 九、教训

1. **"挂死"先排 panic**：池化 worker 的 panic 不传播到看门狗，表现与同步
   阻塞同形。复现时必开 `RUST_BACKTRACE=1`，并区分"N 秒硬杀"与"0.3s 就
   panic、等满 60s 才记账"。
2. **新增字符串改写器 = 字节切片高危区**：所有 `split_at`/`&s[..n]` 的
   `n` 来自长度运算时必须 `is_char_boundary`；非 ASCII 语料（win1252 的
   U+FFFD、中文）是最好的边界探针。
3. **skip 是临时措施不是结论**：被 skip 的文件会永久退出分母，基线数字
   静默少一截；根因修掉当天就该解除 skip 并记账。
