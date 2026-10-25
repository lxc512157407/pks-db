# BATCH-143：plan70 pg-regress 速修清偿登记册（③类 bug 七件 + 环境/口径对齐二件）

> 2026-10-25/26。plan70 pg-regress 语料三分类清理（docs/plans/plan70-pgregress-triage.md
> v1–v11）中**已修复项**的登记入册——"注释在、清单亡"预防：修复细节以
> 本册为反查锚，源码注释只留 BATCH 号。全部修复走"语料锚点 → 最小复现 →
> 修复 → 全量回归"四步，净负试探两次干净回退（range 剥壳 / 全局 NULL 翻
> 渲染，未入本册——无产物可登记，教训见 plan70 账本 v8/v9）。

## 一、③类我方 bug（七件，全修复+回归锚）

| # | 定级 | 缺口 | file:line（修复落点） | commit | SLT 回归锚 |
|:-:|:--|:--|:--|:--|:--|
| 1 | 🔴 | Bool 列静默 NULL 假行（PG 't'/'f'/非法报错三态全丢） | executor 装载 bool 强转段（schema 驱动） | `3dbdd5c9e` | boolean.slt（36→**55/55 满分**） |
| 2 | 🔴 | 数组渲染只吐首元素（v1 `value(0)` 真 bug，v2 重写递归） | `arrow_conv/pg_array_text.rs`（v1 `8d1674db4` → v2 重写 `b80bc5202` 并行窗口汇合） | 见左 | aggregates.slt any_value 族 + pg_array_text 单测 4/4 |
| 3 | 🔴 | 实路径 COPY 无消费通道（数据装载链从收编首日断——"Column count" 拒） | `tests/slt_corpus_runner.rs` expand_copy_stdin 并列实路径分支（读文件→INSERT VALUES） | `1ebb4c7b7` | aggregates.slt 20→27（sum(b)=431.7726 真值首现）+ mini 三步复现锁 |
| 4 | 🟠 | mirror 开关调用缺 feature 门控（vector-search 外组合 E0599 挡全跑批 ~2h） | `router/knn_predicate.rs` mirror_enabled 无门控转发 | `42cf25d3d` | 双组合编译 0 错（sql-compat / +vector-search）；审注可回退 |
| 5 | 🟠 | 跨文件会话态污染（event_trigger.slt:512 set timezone 无 RESET → @all 后续全 GMT） | `tests/slt_corpus_runner.rs` run_file 开跑前 reset_session_timezone + efd 回默认 | `9a1d2dad4` | horology 29→56；timestamptz +5；二分五轮+tz-render 插桩锁死 |
| 6 | 🟠 | elements_text null 元素=空串非 SQL NULL（三层：UDTF/表函数/runner 裸 sentinel 剥行） | `jsonb_functions.rs`（NULL_SENTINEL + one_col_table 认哨兵）+ runner 剥行 | `21d65d9c3` | jsonb.slt 622→624；json 241 零回归；zz_pq 最小复刻 1/1 |
| 7 | 🟡 | SIMILAR TO 当字面正则（%/_ 失通配语义，DF 55 行为） | `router/df_jsonop.rs` similar_to_regex 转译 + regexp_like 改写 + needs 门控 HasSimilar | `333ce32a4` | strings.slt:389 转绿（112→113）；全量 2616→2617 |

## 二、②①环境/口径对齐（二件，非引擎 bug）

| # | 缺口 | 处置 | commit | 锚 |
|:-:|:--|:--|:--|:--|
| 8 | pg-regress 语料期望 PST（pg_regress harness 硬编码时区）vs 我方 GMT 渲染 | 跑批 env `PKS_TIMEZONE=PST8PDT`（对齐 PGTZ 惯例，非改引擎）；`scripts/nightly_rotation_gate.py` pg-regress 分支注入 | `847a990ac` | horology mismatch 41→29；全量 +57 |
| 9 | `SET extra_float_digits = 0` 被吞不落态（PG 定态 float4 %.6g / float8 %.15g） | runner 捕获（逐行扫——连体 `# psql-cmd..\nSET..` 首词判定失效实锚）+ pg_efd0_fmt(digits) 按列宽分流渲染 | `b4e26bd96` | aggregates +1（431.773）；float8 76→83（mm 8→1） |

## 三、语料侧修正（②类转换器损伤，一件）

| # | 缺口 | 处置 | commit |
|:-:|:--|:--|:--|
| 10 | jsonb_array_elements_text 两块期望被转换器掐 4 行（PG 源 out 7 行铁证；SLT 期望区空行=块尾铁律致 NULL 行不可表达） | 期望按源 out 补 7 行 + `\pset null NULL` sentinel 表达（boolean.slt:428 惯用法） | `21d65d9c3`（与 #6 同链） |

## 四、净战果与口径

- 全量 query 面 **2492→2617（32.9%→34.5%，+125）**，mismatch 986→199，
  exec_err 4091→~3995；boolean 满分、float8 mm 8→1、json/jsonb 97%+。
- 口径纪律：全量须**前台跑批**（Git Bash 后台任务丢 env 前缀，full2 假低分
  实锤）；台账 expected 值数是 norm 折叠后口径，行数对账回语料原文。
- 冒烟：`SLT_CORPUS_DIR=corpus/pg-regress-slt SLT_FILES=@all
  SLT_BOOL_STYLE=tf PKS_TIMEZONE=PST8PDT cargo test --test
  slt_corpus_runner --features sql-full slt_corpus_sweep -- --test-threads=1`。

## 五、移交（未修项 → BATCH-144 立项册）
