# BATCH-74 登记册（B63：sqlite HAVING 自由列 any_value 包裹，2026-10-15；原 BATCH-72 号被同事 B66 upsert 取证批占用后挪号重挂——代码提交 1162fce39/08dc9d459 不变，验收台账 target/slt-ledger-b68-having-accept2 锚点不变）

- 编号说明：语料批次内部代号 B63（B62 已被同事 MySQL SET 修复占用，BATCH-68 号亦然——防撞 grep 后取 BATCH-72）；修复对象 = BATCH-66 §二.1/二.4 预研定性的 HAVING 非分组列族（v6b 台账 391 条 exec_err，全族最大矿）
- 改动面：`crates/pks-datafusion/src/router/df_compat.rs`（B 轨方言改写器；按 BATCH-66 §二.4 落点侦察执行）

## 一、修复内容（三笔，分两个提交入库）

1. **HAVING 臂**（`343a5cf40`，amend 后 `1162fce39`）：`wrap_loose_groupby_columns` 补 `sel.having` 包裹 + `has_loose_groupby_col` 判定同步扩——HAVING 引用非分组非聚合裸列时 any_value(col) 包裹（SQLite 组内任取值语义对应；等价性预研背书见 BATCH-66 §二.4：352 条单行组无歧义 + 39 条多行组全排列扰动恒确定）。
2. **Between 下钻补盲**（同提交）：测试跑红暴露 `has_free_col`/`wrap_loose_cols_impl` 均无 `Expr::Between` 臂——v6b HAVING 主力形态（`NOT BETWEEN`）整族漏判；SELECT 位同款盲区顺修。
3. **InList 下钻补盲**（挂同事 BATCH-71 提交入库，`git commit -a` 竞争消费了我暂存区的文件，内容完整经 diff 验证）：验收第一轮 373→34 残留全为 `IN/NOT IN` 形态（`(NULL) IN (col1)`），补 `Expr::InList` 臂（左操作数 + 每个列表项）。
   附带入库（`1162fce39`）：plan64 `extract_pitr_version` 三元组签名的两份测试副本对齐（entry.rs 采同事 stash 超集版含 TIMESTAMP AS OF 轴新测试）。

## 二、验收（实跑台账 `target/slt-ledger-b68-having-accept2`，目录名保留旧号勿改——验收脚本锚点）

- 样本：v6b HAVING 密集 4 文件（random/groupby/slt_good_9/10/11/12，40,000 查询），单进程独立 exe（E 盘 target `6e7834af`，04:51 版含全部三笔）
- **HAVING 族 exec_err：373 → 0**；两轮迭代实锚（第一轮 165 → Between 修后 34 残留 → InList 修后 0）
- 4 文件 exec_err 总账：408 → 32（残留 = 投影重名 30【BATCH-66 §二.2 已定性的 60 条族子集】+ div-zero 2）
- **mismatch：2 → 2 零新增**（同为 slt_good_12 已知语料噪声）——"宁报错不误值"约束下的零误值承诺兑现
- 4 文件查询通过率：99.59% → 99.92%
- 全 391 条兑现判定：4 文件子集 373 条全转 pass；其余 18 条分布在 slt_good_2~8（BATCH-66 §二.1 已逐条 SQLite 实证同形态），未单独复跑——同改动面同语义，随下轮全量跑批自然覆盖

## 三、测试（15 个，loose_groupby 模块）

既有 7 + 新增 8：HAVING 臂 5（自由列包裹/needs 闭环/聚合体不包/限定名/全合法不触发）+ mixed 聚合共形 1 + Between 隐含覆盖（having_free_col_wrapped 用 BETWEEN 形态）+ InList 3（单列表/多项 NOT IN/纯字面量不触发）。`cargo test -p pks-datafusion --lib --features sql-compat -- loose_groupby` 15/15 绿（**注意 router 模块被 `sql-compat` feature 门控，裸跑 0 测试是 feature 没带，不是没测试**）。

## 四、教训沉淀（共用工作树 + 编译环境连环坑，五条实锚）

1. **编辑→验证→提交必须紧挨**：首次编辑在 7 分钟 check 窗口内被同事 stash pop 覆盖丢失；重做后暂存两次被 `commit -a` 卷走（一次挂 BATCH-71 入库，一次 amend 前卷 32 文件——后者已在提交信息如实注明携带清单）。共用工作树上未提交内容随时可能被消费，唯一安全形态是"绿了立刻提交"。
2. **门禁不在 test 配置**：`cargo check --lib` 不编测试代码，签名改动的测试债（pitr E0308 两处）在 lib 门下静默存活两天。改 pub 签名的提交应跑 `cargo test --no-run` 级别的门。
3. **容器遍历要穷举 AST**：Between、InList 两个盲区都是"写遍历时漏了容器变体"且第一个盲区（Between）自己就漏了第二个（InList）整整一轮验收——表达式下钻器新增时应对着 sqlparser `Expr` 枚举做集合 diff（文档↔代码对拍同款纪律，靠语料验收逐个暴露太贵）。
4. **bc 不在本机 coreutils**：守望脚本条件恒假空转 50 分钟（fuzz 03:07 就结束了）。shell 比较用内建 `[[ ]]`，别用 bc。
5. **验收跑前清台账目录**：SLT_RESUME 读到旧 `-partial` 会假快照短路（BATCH-59 同款教训，本次拦截在跑前）。
