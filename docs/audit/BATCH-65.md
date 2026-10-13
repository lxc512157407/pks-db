# BATCH-65 登记册（B59→顺延：suite 两线 IS 列清单收编 + 首跑事故三则，2026-10-14）

- 编号说明：语料批次内部代号 B59（承接 BATCH-63 §四 "innodb/sys_vars suite 铺开"），`docs/audit/` 顺延 **BATCH-65**。
- 基线：suite 两线 v1 代际（10-08，同事）：innodb 63.9%（14,558/22,798）、sys_vars 57.8%（1,822/3,153）。
- 改动面：`scripts/mysql_mtr_to_slt.py`（`_INFO_SCHEMA_COLS` +13 表）；两 suite 线 mid+norm 用主线管线全量重生成（sys_vars 739 文件 18,058 语句 / innodb 697 文件 25,512 语句）。

## 一、修复：IS 列清单 13 表（MySQL 官方列定义）

sys_vars 首跑 err 主宗 = `innodb_metrics` 族 223 引用走 unused 单列兜底 → 真列名全炸（"No field named name" 114+ 条）。补：innodb_metrics/innodb_foreign/innodb_foreign_cols/innodb_index_stats/innodb_table_stats/innodb_tablestats/innodb_datafiles/innodb_buffer_page/innodb_session_temp_tablespaces/innodb_ddl_log/data_locks/tablespaces（多列无害、少列即 Schema error——B51/B54 同律）。

## 二、验证（v3-clean 干净代际台账）

- **sys_vars**：57.8% → **78.3%**（2,267/2,894）；err 813→150；pfs not-found 197→0、No-field-named-name 114→0。单轮 85s 直通零挂死。
- **innodb**：63.9% → **70.4%**（14,953/21,225，合成口径：主体 620 + 尾段 seg0b/1/2/3）；err 6,225→6,096。No-field-named 105→57。
- innodb 残余主宗（引擎面矿，语料侧已到顶）：json_extract 未注册 1,110 + json_set 366、ENUM 值域校验过严 999、MemberAccess 291、pkey non-null 244。
- 自测 41/41。

## 三、跑批事故三则（runbook §2 已同步）

1. **台账目录撞名**：我的 `suite-innodb/sysvars-v1/v2` 与同事 10-08 产线同名，两会话并发混写 partial。sysvars v3-clean 与撞名代际数字一致（侥幸未污染）；innodb 侧撞名代际不可信，以 v3-clean 合成为准。**纪律：台账目录名带会话/批次后缀。**
2. **新死相 rc=0xC0000409（栈溢出崩溃）**：innodb 长跑态三连崩同点（620 文件处），二分定位毒文件 `transportable_tbsp-debug.slt`（solo 复现：`set session debug` 崩溃注入点，324 语句，看门狗/语句级 timeout 双双兜不住）。挂死规律家族 +1 形态：除"僵死"外还有"崩溃"。
3. **python 接力器 MemoryError 阵亡**：同事全量构建挤压内存期（free 14GB，4 rustc 峰值 20GB），监控进程自身也吃紧。接力器应捕获降级；起跑门 startup_halt 熔断工作正常（rc=0 files=0 + startup_halt 落账，非静默丢失）。
4. 附：`alter_tablespace_partition.slt` 单跑 expand=1→filter=0 被拒（无打印路径）；源码走查 `range(col1 * 2)` 表达式参数不应判炸弹——runner filter 面疑点，低价值（24 语句）不深挖，此册登记留痕。

## 四、覆盖面更新

两 suite 线从"v1 旧代际"升到"v3-clean 新代际全量"（sysvars 739/739、innodb 695/697）。全库已跑覆盖维持 ≈99.8%（runbook §0 同步）。下一批候选：① json_extract/json_set 引擎注册（1,476 条，主线+suite 双线受益）；② ENUM 值域校验宽严面（999 条，DSQP 侧）；③ MemberAccess→JSON path（291 条）。
