# BATCH-67 登记册（B61：json_extract/json_set UDF 真实精算，2026-10-14）

- 编号说明：语料批次内部代号 B61（原拟 B60/BATCH-66 与同事 sqlite random 复跑批次撞号，顺延）；`docs/audit/` 顺延 **BATCH-67**。
- 基线：suite innodb v3-clean（70.4%，json_extract 1,110 + json_set 366 未注册）。
- 改动面：`crates/pks-sql-compat/src/math_functions/fn_tail.rs`（UDF 第四组）。

## 一、实现（fn_tail UDF 第四组，真实精算非穿透）

- 形态普查：语料 1,511 调用全为 `json_extract(j, '$[N]')` / `json_set(j, '$[N]', v)` 数组下标形态（blob_partial_update/json_small_partial_update 族 json 列往返）。
- `parse_json_array_index` 辅助（`$[N]` → i64，其它路径形态 None）；serde_json 真实解析：json_extract 越界/解析失败 → NULL（MySQL 同语义）；json_set 越界 **append**（MySQL 同语义），值参合法 JSON 直用、否则按字符串。
- 途中自纠 1 处：`v.get(n)` 的 `i64: Index` trait 不满足 → `n as usize`（cargo check 抓出）。
- 门：`cargo check -p pks-sql-compat` 零错；release runner 重编通过。

## 二、验证

- 探针 7/8：extract 取值/越界 NULL、set 原位/越界 append、往返全过；`update set col=json_set(...)` 报引擎 UPDATE 面未实现（非本批函数面，innodb 线残余主宗 196 条同族，挂账）。
- 5 json 主宗文件对拍（v3-clean→本批）：**+1,007 ok**（json_small_partial_update_02 +640、_01 +320、_03 +30、blob_partial_update +17）。
- **innodb v4 全量**（`suite-innodb-v4-json`，一轮直通零挂死）：70.4% → **75.8%**（16,096/21,247，+1,143 ok）；json_extract/json_set 指纹双双清零。
- **主线 v16 回归**（`v16-mysql-mtr-b60`）：同集 85.74% → **85.75%**（+9 ok 零下跌；主线 json_extract 11→0）——json UDF 对主线无回归、微增益。
- 十一波累计（主线）：v6 76.40% → **85.75%**（+9.35pp）。

## 三、跑批尾段事故（续 BATCH-65 §三 系列）

- v16 r0 在 270 文件挂死；接力器"轮超时"分支的 `runner_pid_recent()` 时间窗判定**误抓/漏杀**，三个轮次进程（9296/22152/41772）全部僵死残留 10 小时才被人工收割——接力器收割逻辑不可靠。教训：判活应绑定 `Popen.pid` 本身（轮内持有，`p.poll()/p.kill()` 即可），勿按进程名扫描+时间窗猜测。
- 台账目录撞号第二例：本批次号 B60 与同事并发批次撞——**批次号/台账目录名领地意识**：起名前 grep `docs/audit/` 与 `target/slt-ledger-*` 前缀。

## 四、下一批候选

innodb 残余主宗：ENUM 值域校验过严 999（DSQP 侧）、MemberAccess 291、UPDATE 面未实现 196、pkey non-null 244、Column conversion 170。主线残余 9,408 条（already exists 384 / 跨文件 fixture ~580 / type_coercion ~190）。
