# PKS-DB 上线硬化总结（2026-07-12）

> 部署形态：**多实例服务端**（HTTP/MCP 对外，同进程多 `PksDb` 实例）—— 最严标准。
> 本轮对照当前代码（非旧审计）核查并修复全部上线核心阻塞，**14 commit** 全在 master。

## 一、完成范围（按域）

### 🟢 国密 CT 侧信道（核心卖点，全部秘密标量路径常量时间）

| 修复 | 内容 |
|------|------|
| CRYPTO-001 | SM2 加密/解密/ECDH 的 nonce k + 长期私钥 d 改用已存在的 `scalar_mul_ct`/`scalar_mul_g_8bit_ct` |
| CRYPTO-002 | SM9 用户私钥 t2·P1（固定基）接 `scalar_mul_p1_secret_window`；签名 nonce [l]·dB（变基）新写 `scalar_mul_g1_var_ct`（G1Jacobian::add add-2007-bl + Montgomery ladder，镜像 SM2 已验证版） |
| CRYPTO-003 | SM9 主密钥 ks·P2（G2）新写 `EcPoint2::select` + `ec2_scalar_mul_p2_ct` |
| CRYPTO-005 | `U256::lt` short-circuit 改 `sub_words` 借位判定（常量时间） |
| CRYPTO-006 | SM9 wrap/G1 窗口标量乘去 `if digit!=0`（digit=0 选单位元 no-op） |
| CRYPTO-008 | Montgomery 最终减法分支改 `select_words` mask |

**SM2 + SM9 四条秘密标量路径（ks/t2/l/r）全部常量时间。** 验证：SM2/SM9 KAT + 参考向量 + sign/verify + CT==非CT oracle，144+ 测试全绿。

### 🌐 HTTP 远程可利用面

| 修复 | 内容 |
|------|------|
| EPMC-001 | loopback 也强制 API Key（堵恶意网页跨域读写本地库）+ `PKS_SERVER_ALLOWED_ORIGINS` CORS 白名单后处理 |
| EPMC-002 | admin backup/restore 改填 `backup_path`（原 `data.path` 致功能失效 + 绕过路径校验） |
| /sql body | 照搬 `/dsqp` 的 Content-Length + 流式帧上限（原裸 `collect()` 无上限可 OOM） |
| ENGINE-004 | SSRF 新增 `resolve_and_validate`（DNS 解析逐 IP 复检，堵 rebinding）+ reqwest `Policy::none()`（堵 redirect） |

### 🔀 多实例隔离（**所有生产路径全局清除**）

| 全局 | 处理 |
|------|------|
| GLOBAL_AUDIT_MANAGER | 实例化为 `executor.audit_manager`（消除审计串扰） |
| RESULT_BUFFER (FFI) | per-handle `HandleEntry{db,result}`（消除并发 UAF/数据串扰） |
| GLOBAL_VIEW_MANAGER | 实例化为 `executor.view_manager`（消除视图定义/数据串扰） |
| approx global_cache | 生产本就用 `self.approx_cache`；删遗留 shim |
| GLOBAL_CAMAL_CACHE | 实例化为 `executor.camal_cache`，经 `StorageBackend::set_camal_cache` 注入 bitcask PksEngine/RegionManager（OnceLock，消除调优参数串扰） |
| GLOBAL_SESSION_MANAGER | 删除（死全局） |

剩余仅进程级合理单例（AUTO_ID/TXN_ID 原子计数器、JOURNAL_FILE_CACHE 按路径键、TTL worker、GPU_CTX 硬件单例）——多实例可接受。

### 🛡 OOM / 长度防护

- ENGINE-016：FFI open/execute/create_table 加 `MAX_FFI_INPUT_LEN=64MB`
- EXEC-003：备份恢复 entity/kv/text/graph 段补长度上限（镜像已保护的 table/kg 段）

### 📋 审计完整性

- PROTO-001 / E3：`audit()` 返回 `PksResult<()>`，锁中毒由 warn+丢弃（fail-open）改 `tracing::error`+Err。DDL（create/drop_table）propagate（fail-closed）；已提交写 + clear 用 `let _ =`（避免对已落盘操作返回假错误致客户端误重试）。

## 二、Commit 列表（master，时间序）

```
05619627 fix(crypto): SM2加密/解密/ECDH + SM9 标量乘常量时间化（Batch B）
93b4994d fix(http): loopback强制鉴权 + CORS白名单 + admin backup字段 + /sql body上限（A1-3）
23bf2e06 fix(net): SSRF DNS rebinding 复检 + 禁重定向（A4）
6a796380 fix(isolation): 审计管理器实例化 + FFI per-handle 结果缓冲（D1-2）
ef79e26f chore(isolation): 删除死全局 GLOBAL_SESSION_MANAGER（D3 partial）
776caaf7 fix(crypto): SM9 固定基 CT——主密钥 ks + 用户私钥 t2（C1-2）
8aaa83b7 fix(hardening): FFI 入参长度上限 + 备份恢复段 OOM 防护（E1-2）
d207bf75 fix(crypto): SM9 签名 nonce 变基 CT（C3）
7c48eaf7 fix(isolation): 物化视图生产路径实例化（D3）
ef1abb8d refactor(isolation): 删除 VIEW/approx 全局单例，测试迁本地实例（D3 收尾）
8dbf12c4 fix(audit): 审计锁中毒 fail-closed（E3）
42f800e5 fix(tests): 修复 ttl_bridge 删除后孤立预存编译错误 + 过时断言
a592b95b fix(isolation): CAMAL 调优缓存实例化（最后一个生产全局，D3 完成）
```

## 三、验证

- 每批 `cargo check --lib` 0 error（铁律 24）；crypto 批用 `--features sql-full`/`remote-embed` 覆盖
- 密码：SM2/SM9 KAT + 参考向量 + 「CT==非CT」oracle + 曲线方程验证
- 存储：bitcask open 20 + insert 20、camal_ops 32、camal_tuner 7、backup 16 全绿
- lib 全量单测零回归（2 个失败在未跟踪 pattern-cache WIP，非本次引入）

## 四、仍待处理（非上线阻塞）

- **类型系统缺口**：Date/Timestamp、Decimal、Enum（见 `plan-datafusion-integration.md` 已知缺口）
- **SQL DDL/DML**：CREATE INDEX / ALTER TABLE / VIEW、UPSERT、SQL 事务、多行 INSERT（已确认此前修复，见 e8b96851）
- **未跟踪 WIP**：pattern-cache 特性（src/cache/intelligent.rs 等）有 2 个失败测试待修；工作区 42 个预存文档改动待提交
- **测试基础设施**：根目录 `*.profraw`（覆盖率产物）会挡铁律 28 hook，建议加 .gitignore 或设 `LLVM_PROFILE_FILE`

## 五、相关文档

- 计划文件：`.claude/plans/misty-swinging-teapot.md`（含完整分批方案 + 执行状态）
- 审计报告：`docs/archive/20260701bug.md`（原 124 项发现，本次修复状态见文末更新）
- DataFusion 集成：`docs/plan-datafusion-integration.md`
