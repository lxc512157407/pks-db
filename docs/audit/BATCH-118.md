# BATCH-118：plan65 S16/S17 — json/jsonb 语料长尾清偿轮

日期：2026-10-22
语料：`corpus/pg-regress-slt/json.slt` + `jsonb.slt`（890 query / 498 statement）
口径：`SLT_BOOL_STYLE=tf`（PG t/f 渲染；默认 `01` 会造 ~40 条假 mismatch）

**窗口归属**：本台账覆盖 S15 收尾 → S17 收尾的水位推进。其中 **S15 / S17 属本
窗口**（`0e6467f59` / `b0488f6f3` / `a3652ee47` / `d52b54e2a`），**S16 属同事
窗口**（`cde241425`）；后续 S18（`ab5687052`）亦为同事窗口，其基线取本台账
675。跨窗口台账不可直比（runner 环境与数据资产状态不同），逐批净增以各自
台账为准。

## 一、结果（实测）

| 阶段 | pass/总 | 通过率 | 增量 |
|---|---|---|---|
| 本轮起点（S15 收尾） | 541/890 | 60.8% | — |
| S16 populate_record 类型化渲染 | 565/890 | 63.5% | +24 |
| + 语料数据资产补齐（COPY 解锁） | 641/890 | 72.0% | +76 |
| + `AS (…)` 别名列定义 / `@@` 分流 | 666/890 | 74.8% | +25 |
| + `@@` 判据放宽 / CTAS NOT NULL | 669/890 | 75.2% | +3 |
| + jsonb→整数 cast 浮点中转 | **675/890** | **75.8%** | +6 |

mismatch 415 → 160；exec_err 78 → 55。

## 二、本轮修的根因（按收益排序）

### 1. 语料数据资产缺失（+76，最大单项）

`COPY testjsonb FROM :'filename';` 的变量链（`\set filename :abs_srcdir
'/data/jsonb.data'`）在 slt 语料里**完整存在**，但：

- `tests/slt_corpus_runner.rs::replace_data_dir` 的守卫是
  `corpus_root.file_name() == "pg-regress"`，而跑批语料根叫 `pg-regress-slt`
  → 变量链**从不物化**；
- `corpus/pg-regress-slt/data/` 目录根本不存在（语料转换脚本
  `pg_regress_to_slt.py` 完全没处理 COPY，数据资产从未随转换导入）。

后果：`testjsonb` 是**空表**，72 条 `@>`/`?`/`@@`/`@?` 断言的期望值
（194/337/42…）全部对不上 → 全记成产品缺陷的 mismatch。

修：① 守卫放宽为前缀 `pg-regress*`；② 补齐 15 个 PG 官方数据文件到
`corpus/pg-regress-slt/data/`；③ `rewrite_copy/copy_from.rs` 对 `.data`
按 **PG COPY text 语义**（tab 分隔 + header=false）——本仓未知扩展名兜底
CSV 逗号，把单列 JSON 行按逗号切碎，落 `Column count doesn't match`。

> 数据版本校验：`jsonb.data` 按语料期望值逐条核对（194 / 0 / 337 / 42 / 1
> 全中）确认是 PG `REL_17_STABLE`，未凭记忆伪造。

### 2. `@@` 被全文检索层吞掉（+43）

`@@` 在 PG 里是**双语义**操作符：全文检索（`tsvector @@ tsquery`）与
SQL/JSON jsonpath 谓词（`jsonb @@ jsonpath`）。`rewrite_pg_fulltext` 无条件
把 `@@` 改写成 `match_against(…) > 0`，于是 `df_jsonop` 永远拿不到
`BinaryOperator::AtAt` 节点。

**空表时代这 43 条是"通过"的幻觉**（谓词被短路）；数据灌进去后才暴露为
`Binary operator 'AtAt' is not supported`。

修：右操作数是 jsonpath 字面量时原样放过。判据：含 `$` 且（以 `$` 开头 /
`exists(` / `strict ` / `lax ` / 体内含 `$.`、`$[`、`$ ?`）。tsquery 语法无
`$`，双向不误伤。

连带：df_jsonop 自带的 `at_question_at_at_rewritten` 单测**此前长期红**
（失败在 needs 前置检查），本轮转正。

### 3. 表函数别名列定义 `AS (x int, y int)`（+6）

sqlparser 的 `TableAlias` 只收列名标识符、不收类型 → `AS (` 落
`Expected: an identifier after AS, found: (` → 整句进不了 AST → 列名提示
（`__pks_cols2:`）注入无从发生。

修：新增 `parser/rewrite_srf_alias.rs`，`AS (x int, y int)` →
`AS __pks_srf (x, y)`。窄化到 `) AS (` 形态，`CREATE TYPE jbpop AS (…)`
零扰动（有回归测试钉住）。

### 4. 两个 PG 语义偏差（+3 / +6）

- **CTAS 不传播源列 NOT NULL**（PG 只有 `CREATE TABLE … LIKE` 才复制约束）。
  此前照搬 Arrow schema 的 nullable，`CREATE TEMP TABLE rows AS SELECT x …`
  的 x 列被判 NOT NULL → `UPDATE rows SET x = NULL` 被拒（2 条）。
- **jsonb → 整数 cast 需截断小数**。`'12345.05'::jsonb::int2` 期望 `12345`，
  Arrow 拒带小数点的字符串直转整数。修：插一层 `DOUBLE PRECISION` 中转。
  ⚠️ sqlparser 0.62 的 `Int2/Int4/Int8` 是**专属变体**不是 Custom 名——
  按 Custom 判定会静默永不触发（本轮踩到，两轮编译才发现）。

## 三、剩余挂账（按性质分类，均非"顺手可清"）

### A. 架构级 / 需单独立项

| 项 | 条数 | 判据 |
|---|---|---|
| tsvector 族（`json_to_tsvector`/`jsonb_to_tsvector`/`ts_headline`） | 48 | 需 FTS 子系统（tsvector 类型 + 词典 + 排名 + headline），非 json 面；仓内只有 `to_tsvector → match_against` 的 BM25 桥接，无 tsvector 存储语义 |
| json / jsonb 运行时无法区分 | ~16 | 两者在本仓同为 Utf8、无类型标记，渲染差异（保原文 vs 规范化）无法在值面还原 |
| populate_record 域列（`ia1d`/`ia2d` 等） | 残余 | 语料转换器丢失 `CREATE DOMAIN` 语句，列类型镜像拿不到（cde241425 已挂账） |
| 规范化语料线无数据资产 | 夜巡/bench | 夜巡与 `bench_v5*.sh` 跑的是 `corpus/pg-regress-slt-norm/`（规范化变体，**未入库**、本地生成），其 `jsonb.slt` 仍有 `COPY … :'filename'` 但该目录下无 `data/` → 与主仓库线**同样的空表幻觉**。本轮数据资产只入库在 `pg-regress-slt/data/`（白名单允许的三条语料根之一）；`-norm` 线需另补数据链或改用主目录（跨面，另批） |

### B. 已证否 / 有意保持报错

| 项 | 条数 | 判据 |
|---|---|---|
| SRF 裸调用当标量（`json_object_keys(x)`、`jsonb_each_text(…)`） | 4 | plan65 S15-2 试过归一：**净通过 0 且产出形状错误的数据**，已主动回退（`b0488f6f3`）。产出错的数比诚实报错更糟，保持 `Invalid function` |
| `pretty` 模式 | 1 | 语料期望含 psql `+` 续行包裹（显示层产物），harness 无法复刻 |

### C. 长尾单项（合计 ~15 条）

> **2026-10-23 回访（BATCH-120）**：本表 S17 挂账经 S18–S21 消费后剩余项已由
> `docs/audit/BATCH-120.md` 清偿（`?|`/`?&` 2、jsonb_agg ORDER BY 4、REGCLASS 2、
> array(subquery) 1 → 7 pass + 1 显示层 + 1 前移，水位 757/890）。下表为 S17
> 时点原貌，保留供追溯；现行挂账以 BATCH-120 §三 为准。
>
> **2026-10-23 回访二（BATCH-122）**：BATCH-120 前移的 2 条
> （json[b]_build_object 数组值拒收）已由 `40da468c6` 收口（值分支承接
> `ScalarValue::List`，stmt ok +2 零回归）。至此本表 C 类**全部处置完毕**：
> 7 pass（120）+ 2 pass（122）+ 1 显示层（harness 口径，挂账）+ 1 前移后
> 同批收口 + 余 3 条（`No field named q` 整行引用、`array_element` 下标、
> `(f(x)).*`）归同事 S24/S25 排产桶。语料重生成尝试已撤回（`65eaf16ae`，
> 本地 `.out` 漂移禁重生），回退后全量复测 **796/890（89.4%）**
> （`target/slt-ledger-docsync`，含同事 S23/S24a）。
>
> **2026-10-23 回访三（BATCH-124/125 + 同事 S25 全套）**：水位 796 →
> **808/890（90.79%）**（plan65 S25 三件合账口径）。本窗口三批：
> BATCH-124（下标列键 `test_json[id]` 2 + `FROM repeat()` 行生成 1，
> `3abde2f7a`+`6bc026521`）、BATCH-125（jsonb_strip_nulls 渲染双型分叉 4，
> `7c0c44b37`）；同事 S25 一二三件（比较六族/exists_all 空集/object_keys）。
> §D mismatch 侧同步消减：write-side（strip_nulls 4、delete 键集 3 等）
> 与 B3 比较族已清，剩 FTS 架构挂账（§A，~52 含诚实显形）、列型镜像 14
> （route.rs 序列批落库后解锁）、语料行数差等低优先项。json lane 独立面
> 官方收官声明见 plan65 S25 段。
>
> **2026-10-24 回访四（午间标准口径复测，ledger `slt-ledger-pgjson-20261024-noon`）**：
> 水位 808 → **862 pass + 8 认可 / 890 = 97.8%**（增量全在 plan68 v6–v9 同事
> 窗口；json lane 独立件零回归零进步）。回访三“列型镜像 14”系 plan65 转述：
> plan67 台账亲数 11（json.slt 5 + jsonb.slt 6），v10 复测另收拢
> json.slt:1555 字面量形态（byte-span，修法 = 改写层常量折叠，不入列型镜像
> 面）→ 渲染空格共 12 项同症状、修法分叉（plan68 §3 v10）；count(*) 语料
> 行数差 3（:2616/:2624/:2635）维持挂账；FTS 族余量以 plan68 §3 残量归属
> 为准（`json[b]_to_tsvector` 三参形态 stmt_error 8 + `jsonb_pretty` 3 已认可）。
>
> **2026-10-24 回访五（晚，byte-span 清偿，`8aa425373`）**：json.slt:1555
> （`json_build_array` 内 `json '…'` 字面量被 jsonb 归一加空格）翻转——
> `json_build_array` 拆去 jsonb 别名、注册 PG json 口径独立 UDF（合法 JSON
> 文本原样透传，仿 plan63 批 F json_build_object）；水位 862+8 →
> **863+8/890=97.9%**（mismatch 18→17 纯 -1 零新伤，ledger
> `slt-ledger-pgjson-20261024-1555fix`）。列型镜像 11 条（plan67 面）不变。

| 指纹 | 条数 |
|---|---|
| `?|`/`?&` 右参为 `'{}'::text[]`（SELECT-list 位置解析失败） | 2 |
| `No field named q`（整行引用 `array_agg(q)` / `row_to_json(q)`，表别名与子查询别名两路都缺复合行展开） | 3 |
| `Unsupported SQL type REGCLASS` | 2 |
| `(f(x)).*` 复合展开（`Expected: end of statement, found: .`） | 2 |
| `array_element does not support type Utf8`（jsonb 下标残余形态） | 2 |
| `array(subquery)` 构造器 | 1 |
| CTAS 聚合 `jsonb_agg(q ORDER BY …)` | 3 |

### D. 值级 mismatch 160（非 error）

需逐族比对（GIN 探测语义、jsonpath 三态、数组文本渲染、排序稳定性等），
不在本轮 error 面清偿范围内。

## 四、方法论沉淀

1. **空表是最大的假象源**：数据没灌进去时，谓词被短路，"通过"不代表能力存在。
   本轮 43 条 `@@` + 72 条 `@>` 族都是数据补齐后才暴露的**真**缺口。
   评估某族能力前先确认表里有数据。
2. **错误指纹消失 ≠ 通过数上涨**：G-15 修 `rows not found`（7 条）后通过数不变，
   这 7 条前移到下一层缺口。台账数字必须看净额，不能看指纹。
3. **共享检出提交后必须同步 index**：本轮用 plumbing 私有 index 提交（`d52b54e2a`），
   HEAD 前进后共享 `.git/index` 仍停在旧 HEAD → `corpus/…/data/*.data` 被显示成
   **staged 删除**，同事若此时 commit 会连带回退本轮改动。收尾执行
   `git read-tree HEAD` 追平（同事改动内容在工作树里不丢，只是丢了 staged 标记）。
4. **跨平台取数要先校验版本**：PG 数据文件按语料期望值反算校验（而非"看着像"），
   确认 `REL_17_STABLE` 后才入库。
