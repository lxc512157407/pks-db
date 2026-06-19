# Plan 10 测试场景清单（门禁阶段）

## 范围

本清单覆盖 Plan 10 目标：文档诚实化、最小 CLI、二进制快照备份格式、基础 metrics 埋点。

当前状态：Plan 0 未通过，本文只定义场景，不表示源码改造已开始。

## 场景矩阵

| 场景 ID | 关联功能点 | 类型 | 覆盖目标 | 当前测试状态 | 后续要求 |
|---|---|---|---|---|---|
| TS-CLI-01 | P10-CLI-01 | 正常路径 | `pks-cli init <path>` 创建可打开数据库目录 | ❌ 未实现 | 集成测试验证目录可被 `PksDb::open_path` 打开 |
| TS-CLI-02 | P10-CLI-01 | 边界值 | 已存在目录、空目录、路径含空格/unicode | ❌ 未实现 | 使用 `tempfile`，禁止依赖工作目录 |
| TS-CLI-03 | P10-CLI-01 | 异常路径 | 无权限路径、文件路径当目录、缺少 path 参数 | ❌ 未实现 | 断言错误码/错误信息，不只断言失败 |
| TS-CLI-04 | P10-CLI-02 | 正常路径 | `exec` 读取 DSQP JSON 并输出响应 JSON | ❌ 未实现 | 覆盖 insert/select 基础闭环 |
| TS-CLI-05 | P10-CLI-02 | 异常路径 | DSQP 文件不存在、JSON 非法、operation 非法 | ❌ 未实现 | 错误需用户友好且不泄露内部路径 |
| TS-CLI-06 | P10-CLI-02 | 持久化 | exec insert 后重新 open path 再 select 可见 | ❌ 未实现 | 证明不是内存临时执行 |
| TS-CLI-07 | P10-CLI-03 | 正常路径 | `stats` 输出 cache/metrics 基础状态 | ❌ 未实现 | 输出格式稳定，可被测试解析 |
| TS-BACKUP-01 | P10-BACKUP-01 | 正常路径 | backup 生成 PKSB 二进制文件，magic/version 正确 | ⚠️ 需补 | 读取文件头精确断言 |
| TS-BACKUP-02 | P10-BACKUP-02 | 恢复路径 | restore 后表、KV、向量、实体数据恢复一致 | ⚠️ 需补 | 用 golden fixture 固化 |
| TS-BACKUP-03 | P10-BACKUP-02 | 异常路径 | magic 错误、版本错误、文件过小、校验和错误 | ⚠️ 需补 | 必须断言具体错误语义 |
| TS-BACKUP-04 | P10-BACKUP-01 | 持久化/完整性 | backup 前 flush，恢复后重启仍可读 | ⚠️ 需补 | 覆盖磁盘路径数据库 |
| TS-BACKUP-05 | P10-BACKUP-01 | 安全 | 篡改任一字节后 restore 拒绝 | ⚠️ 需补 | 校验 SM3 checksum 生效 |
| TS-METRICS-01 | P10-METRICS-01 | 正常路径 | 初始 metrics 为 0 | ❌ 未实现 | 精确断言计数器 |
| TS-METRICS-02 | P10-METRICS-02 | 状态迁移 | 成功 query 后请求数/延迟累计增加 | ❌ 未实现 | 不要求固定延迟值，只断言单调递增 |
| TS-METRICS-03 | P10-METRICS-02 | 异常路径 | 失败 query 是否计入 error_count | ❌ 未实现 | 明确成功/失败口径 |
| TS-METRICS-04 | P10-METRICS-02 | 并发 | 多线程执行时计数无丢失、无 panic | ❌ 未实现 | 使用 atomic/锁，测试并发累加 |
| TS-METRICS-05 | P10-METRICS-03 | DSQP admin | admin metrics 返回结构稳定 | ❌ 未实现 | 覆盖协议输出字段 |
| TS-DOC-01 | P10-DOC-01 | 文档诚实化 | row_cache 标注备用/[Partial] 与实际未接入一致 | ✅ 已标注 | 保持，不把注释当行为修复 |
| TS-DOC-02 | P10-DOC-02 | 文档诚实化 | benchmark 数字都有“单次运行快照/未本地验证” | ❌ 未完成 | 逐文件核对，不批量替换 |
| TS-DOC-03 | P10-DOC-03 | 文档诚实化 | 引用论文模块标注 [Full]/[Partial]/[Stub] | ❌ 未完成 | 标记必须与代码实现成熟度一致 |

## 审核者补充场景（待审核者填写）

审核者应重点补充：

1. CLI 与 DSQP 协议兼容：多表 filters/fields、backup/restore/admin 是否都走标准 DSQP。
2. 备份恢复的崩溃恢复场景：写一半文件、恢复中断、恢复到已有非空数据库。
3. 备份格式兼容性：旧版本 PKSB v2/v3、未知扩展段、超大 table/vector 数。
4. metrics 多实例隔离：两个 `PksDb`/`DsqpExecutor` 实例的计数不能串扰。
5. metrics 性能退化：埋点不应显著拖慢热路径。
6. 文档成熟度标记不能夸大：CPU 模拟 GPU、未接入模块必须标 `[Stub]` 或 `[Partial]`。

## 当前门禁状态

- `cargo test --no-run`：通过。
- `cargo test --all-targets`：失败/异常非零退出，Plan 0 未通过。
- `cargo tarpaulin --lib`：失败，未产出覆盖率报告。
- 结论：不得进入 Plan 10 源码改造；不得声称覆盖率达标。
