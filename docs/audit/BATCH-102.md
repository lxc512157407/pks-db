# BATCH-102：COPY FROM stdin 数据流展开为 INSERT（runner 预处理层）

> 2026-10-21 凌晨。`COPY t FROM stdin`（全语料 40 站点）此前 DF parser 直接
> 报错 + 数据行被丢弃 → 表空 → 后续查询成片 mismatch。runner 预处理层把
> COPY 语句 + 数据流展开为等价 `INSERT INTO t VALUES ...`，数据真导入。
> 验证：bit/identity/stats/truncate 四文件 COPY 语句指纹**清零**，
> identity.slt 的 itest9 查询拿到真实数据；statement 粘连/双头/裸 SELECT
> 三类块结构坑由 3 个单测钉住。

## 一、根因与方案

- 语料形态（bit.slt:142）：`COPY t FROM stdin;` → 空行 → `statement ok`
  头 → tab 分隔数据行 → `\.` 终止 →（可能紧跟无空行的下一条语句）。
- 旧路径：`strip_psql_artifacts` 只做数据流截断（`\.` 截断 + 后续补头），
  COPY 语句本身落 DF → `ParserError("Expected: end of statement, found FROM")`。
- 新层 `expand_copy_stdin`（挂在 `preprocess_script` 尾部、`strip_psql_artifacts`
  **之前**）：识别 `COPY <target> FROM stdin;`（词边界 + 排除 `FROM 'file'`
  文件形态与 psql 变量形态）→ 向后扫数据流（跳空行/头行）→ 到 `\.` 或
  `# psql-cmd: \.`（preprocess 已注释化）→ 整段替换为多行 INSERT。
- 数据转换：tab 分列、`\N` → NULL、单引号翻倍、值加引号。列子句
  `COPY t (b, c) FROM stdin` 的目标名原样带过。

## 二、块结构三坑（单测钉住）

1. **终止符双形态**：本函数在 preprocess 注释化**之后**运行，`\.` 已变
   `# psql-cmd: \.`——两种形态都认。
2. **头管理**：COPY 语句自带前置 `statement ok` 头（在 out 尾，孤儿——
   本块体被 INSERT 替换，须回退删除）；数据流前的头行被扫描跳过不输出；
   展开块自带新头。三个头操作错一个就出 `statement ok INSERT ...` 粘连或
   双头 ParserError。
3. **`\.` 后裸语句**（bit.slt:153 SELECT 紧跟 `\.` 无空行）：原由 strip
   形态 2 补头，本函数先消费了 `\.`——补头职责移到展开点。

## 三、验证

| 文件（HEAD 内容） | COPY 前 | COPY 后 |
|---|---|---|
| COPY 语句指纹 | 6+（identity 6、bit 2、stats/truncate 各若干） | **0** |
| identity.slt statements | ok 105 / err 23 | ok 137/89 合并跑 → **err 19** |
| bit.slt | COPY 报错 + 表空 | 数据导入（25 行）；`v||b` 查询有真数据 |
| stats/truncate | - | pass 持平（8/9=0），stmt_err 持平 |
| copy_stdin 单测 | - | **2/2** + psql_artifact 全模块 9/9 无回归 |

**bit.slt 诚实边界**：数据导入后 mismatch 形态从"COPY 报错"变为
"BIT 值渲染差"（PG 把 `X0F` 按十六进制位串解析渲染 `01010...`；展开 INSERT
按字符串原样插）。query pass 12（此前旧语料口径 17 不可比——本轮是 HEAD
语料 + 数据真在）。BIT 位串字面量语义（`B'0101'`/`X'0F'` 解析）是独立
类型域，不在本批。

## 四、改动

- `tests/slt_corpus_runner.rs`：`expand_copy_stdin`（~110 行）挂 preprocess
  链尾；+3 单测（展开/转义/变量 COPY 不展开）。

## 五、复验

```bash
CARGO_BUILD_JOBS=4 cargo test --test slt_corpus_runner --features sql-full \
  copy_stdin -- --test-threads=1

SLT_BOOL_STYLE=tf SLT_CORPUS_DIR=target/probe_default_files \
SLT_FILES='bit.slt,identity.slt' SLT_SHARED_CATALOG=1 \
SLT_LEDGER_DIR=target/slt-ledger-copy-b102d \
CARGO_BUILD_JOBS=4 cargo test --test slt_corpus_runner --features sql-full \
  -- --test-threads=1 --nocapture
```

## 六、教训

1. **preprocess 管线位置决定所见形态**：函数挂在注释化之后，看到的 `\.`
   已是 `# psql-cmd: \.`——写匹配条件前先确认管线序，两种形态都吞才稳。
2. **替换语句必须管好它所在块的"头"**：SLT 块 = 头行 + 体。替换体时，
   前置头成孤儿（双头）、扫描跳过的头丢失（裸体）、后续块的头（截断
   职责转移）——三个头操作一次想全，每个都能单独炸 parse。
3. **并发窗口的中间态会阻塞验证**：本轮中途同事 interval 批编辑使
   crate 短暂不可编译（保存中间态），等待 3 轮（约 4 分钟）后恢复——
   验证前先 `cargo check` 探测，失败不急着归因自己。
