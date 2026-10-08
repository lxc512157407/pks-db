# 技术债务讨论文档

> **目的**：集中记录所有已知技术债务和设计决策类待议事项，供后续版本迭代讨论优先级。
> **来源**：`docs/NON_CRYPTO_AUDIT_2026-06-23.md` 审计交叉验证后分离出的非紧急项
> **维护规则**：发现新的设计决策类问题或技术债务时，追加到本文档对应分类下
> **2026-07-03 源码核对**：逐项与当前源码比对，移除已修复/不存在的条目——
> #116（GPU shader `mod_mul`，当前实现已是正确的交错二进制法，文档描述的约简错误不存在）、
> #98（turbo_quant `dim%m` debug_assert，代码中不存在）、
> #92（混合检索用 RRF `1/(k+rank+1)` 是标准做法，非"替代向量相似度"，非缺陷）、
> #25 / #116(env_override) / #47 / #DEP-1 / #DEP-2（均已完成，详见 `docs/code-quality/some-question.md` 与 git 历史）；
> 并修正 #115 缓存行号/文件、#DEP-3 依赖计数、A1 路径与 OnceLock 类型。
>
> **2026-07-03 bug 修复**：本次会话修复两个真 bug——
> #DEP-4（`field_index` 读端 `LegacyWireCursor` 按 bincode v1 格式解码，与生产写入的
> 自描述格式 `[num_fields u32][name_len u16][CompactValue]` 不匹配；改为复用
> `binary_codec` 原语正确解析，删除死代码 `legacy_wire_cursor.rs`，测试改用真实编码器）、
> #100（`turbo_quant::dequantize` 非法码值静默返回 0.0；新增 warn 日志使其可观测，
> `quantize_scalar` 加防御性 clamp 保证产出码值在 codebook 范围内）。

---

## 一、架构层技术债

### A1 — GPU OnceLock 全局单例无法释放/重建

- **位置**：[public_api.rs](../crates/pks-gpu/src/gpu/public_api.rs) L13-14 `static GPU_CTX: OnceLock<Result<Mutex<GpuContext>, String>>`，`// STATIC_OK` 标注；`get_gpu_ctx()` L19-24
- **问题**：`OnceLock` 一旦初始化就无法释放或重建。GPU 上下文在驱动崩溃/Hot-reload 场景无法重启
- **当前状态**：标注 `STATIC_OK`，当前无重建需求
- **建议方案**：改为 `Arc<RwLock<Option<GpuContext>>>` 支持 `release_gpu_ctx()` 显式释放（当前未实现）
- **风险**：影响所有 `get_gpu_ctx()` 调用点，返回类型变化，需逐一适配

---

## 二、安全/权限类

### #72 — actuate 操作无用户身份鉴权

- **位置**：[actuate.rs](../crates/pks-executor/src/actuate/) L83 MCP actuate 接口（仅 `validate_actuate_target` 字符串过滤）
- **问题**：当前仅有 target 字符串过滤（输入校验），无用户身份鉴权体系
- **决策**：以插件形式后续实现完整的 MCP 权限体系
- **临时缓解**：建议部署层网络隔离（如仅绑定 localhost），增加 `actuate_enabled` 配置开关默认 false（当前未实现）

### #74 — 环境变量白名单默认全开放

- **位置**：[tools.rs](../crates/pks-mcp/src/server/tools/) L38-53 `PKS_MCP_ALLOWED_OPS`
- **问题**：当前默认行为允许所有操作类型，包括 delete/drop/actuate 等危险操作
- **决策**：#72 插件体系同步解决，插件注册时声明所需操作权限
- **当前**：默认行为维持不变，标注为技术债

### #SEC-ENC-1 — set_encryption 静默降级（已修复 2026-09-19）

- **位置**：三处接受点——[backend_impl.rs](../crates/pks-bitcask/src/bitcask_backend/backend_impl.rs) `BitcaskBackend::set_encryption`（恒 Ok）、[storage_trait.rs](../crates/pks-common/src/storage_backend/storage_trait.rs) `StorageBackend::set_encryption` 默认实现（恒 Ok）、[lib.rs](../crates/pks-config/src/lib.rs) `validate()`（提示"改用 internal（非国密降级）"但 InternalProvider 同样门在 crypto-gm feature 后，承诺不存在）
- **问题**：非 crypto-gm 编译面下 `enable_encryption=true` 静默成功（`Ok(())` + provider 落 None），用户请求加密实际明文落盘；`get_encryption_enabled()` 回读 false（roundtrip 断裂）。违反安全控制 fail-closed 铁律（对照主流 TDE：MySQL keyring 缺失即报错、MongoDB keyfile 缺失即拒启）
- **发现路径**：plan41 §3.2 engine config 扩面测试（2210acbb）首跑暴露 export 回读断裂 → 逐层定性到三处接受点
- **修复（三点收口）**：① bitcask 实现失败即 `Err(CryptoError)` 且**不动现有 provider**（热切换失败不降级正在保护的会话）；② trait 默认实现 `enable=true` 一律拒绝（不支持加密的后端不再静默接受）；③ validate 非 crypto-gm 面 `enable_encryption=true` 一律拒绝（任何 provider 名），错误提示删除不存在的 internal 降级路径
- **回归锚**：`backend_impl_deep_tests::encryption_enable_unavailable_fails_closed` / `encryption_enable_failure_preserves_existing_provider`（双 feature 口径）、`load_save_tests::validate_encryption_without_crypto_gm_rejected_regardless_of_provider`
- **状态**：✅ 已修复（对齐 OWASP fail-closed；错误经 `engine_config.rs` 的 `record_outcome` 落 `report.failed`，不再静默）

---

## 三、算法/精度类

### #115 — SM9 verify 在多消息连续调用场景间歇性失败

- **位置**：[sign.rs](../crates/pks-crypto/src/crypto/sm9/sign.rs) L199 `verify()`，疑似 [precomputed.rs](../crates/pks-crypto/src/crypto/sm9/pairing/mod.rs) L35 的 MILLER_LINE_CACHE
- **现象**：单消息 sign+verify 全部通过；同一密钥对 5 条消息连续 sign+verify 时 verify 偶发 0/N 失败
- **疑似根因**：SM9 配对模块有 3 个全局 `OnceLock<Mutex<Vec<...>>>` 缓存——
  - `MILLER_LINE_CACHE`（`pairing/precomputed.rs:35`）— 最大嫌疑
  - `GT_FIXED_POW_CACHE`（`wrap.rs:35`）
  - `G_PRECOMP_CACHE`（`key.rs:23`）
  缓存 key 碰撞或值被意外修改，导致后续调用返回错误的配对值
- **复现**：[sm9_signature_coverage_tests.rs](../tests/sm9_signature_coverage_tests.rs) L404 `sm9_multiple_signatures_are_all_verifiable`
  （当前测试已放宽为只断言 sign_ok >= 3，不依赖 verify 成功）
- **影响**：SM9 签名验签的可靠性，可能影响生产环境批量验证
- **状态**：待调查（需 debug MILLER_LINE_CACHE 的 key 匹配与并发安全）
- **分类**：算法/精度 + 并发模型（缓存污染）

---

### #QF-1 — QuotientFilter::delete 采用 O(n) 重建式实现

- **位置**：[quotient_filter.rs](../src/storage/quotient_filter.rs) L320-352 `QuotientFilter::delete`
- **现状**：删除时收集所有现存元素完整哈希（排除目标指纹）→ 重置槽位 → 用
  `insert_hash_no_expand` 批量重插，单次删除 O(n)。
- **原因**：原地「左移紧缩」删除在环绕/密集 cluster 下会破坏 QF 导航不变量（元素环形
  左移到规范桶左侧，产生 occupied=true 但 used=false 的幻影槽，致 `find_run_start`
  定位错误、触发假阴性——见 `tests/quotient_filter_tests.rs` 历史 bug 记录）。
  重建式复用经测试的插入路径，结构始终等价于一次干净批量插入，从根上保证正确。
- **评估**：当前可接受——生产路径仅 `insert`（`vector/store/search.rs` 用于查询模式
  学习），`delete` 非热路径。若未来 delete 成为高频操作，需实现标准 O(1) 原地删除
  （含正确的 run 逆向平移 + 规范位/幻影位维护 + 环绕 cluster 处理），并补对应 oracle。
- **状态**：待评估（当前无性能需求）

---

## 四、并发模型类

### #87 — KG 字段无内部锁，靠 `&mut self`

- **位置**：[graph.rs](../crates/pks-graph/src/storage/kg_reasoner/graph.rs) L26 `KnowledgeGraph`（结构体注释明确"非线程安全"）
- **问题**：字段操作靠外部 `&mut self` 保证独占，非 Sync
- **评估**：Rust 类型系统保证独占，可接受。但应在结构体文档中明确"非 Sync，跨线程共享需 `Arc<Mutex<>>`"
- **状态**：文档约束可接受

### #89 — search 同时使用 `&mut self` + 内部 Mutex

- **位置**：[search.rs](../crates/pks-vector/src/storage/vector/store/search.rs) L7 `VectorStore::search(&mut self, ...)`
- **问题**：`search` 签名用 `&mut self`（外部排他）同时内部还有 `Mutex`（双重锁），设计不一致
- **评估**：可工作但设计不统一，长期应统一为内部锁（`&self`）
- **状态**：标注为已知技术债

### #110 — EqualityIndex 靠外部 Mutex

- **位置**：[equality.rs](../crates/pks-executor/src/secondary_index/equality.rs) L15 `EqualityIndex`（注释明确"非线程安全"，由 `DsqpExecutor` 的 `parking_lot::Mutex<GlobalSecondaryIndex>` 外层加锁）
- **问题**：索引结构无内部锁，并发安全依赖调用方在外层加锁
- **评估**：与 #87 同类，文档约束可接受
- **状态**：文档约束

### #111 — RangeIndex 靠外部 Mutex

- **位置**：[range.rs](../crates/pks-executor/src/secondary_index/range.rs) L52 `RangeIndex`（同 #110）
- **问题**：同 #110
- **状态**：文档约束

---

## 五、工程/文档类

### #123 — `from_config` 插件加载失败 log-and-continue

- **位置**：[registry.rs](../crates/pks-plugin-core/src/registry.rs) L143-166 `from_config`（`with_defaults` L123 用 `.expect()`）
- **问题**：`from_config` 加载插件失败时记录日志继续运行，不暴露失败信息给调用方
- **评估**：`with_defaults` 已用 expect，`from_config` 用于用户配置场景，log-and-continue 可接受（用户可能故意只注册部分插件）
- **建议**：在返回的 registry 上暴露 `missing_plugins()` 方法供健康检查（当前未实现）
- **状态**：建议但非强制

---

## 六、供应链/依赖类

> **来源**：[quality-assessment-2026-06-25.md](code-quality/quality-assessment-2026-06-25.md) §2.6 供应链安全（40/100）
> **标注规则**：认领修复前在此声明「🔧 修复中（会话/日期）」，避免重复处理；完成后改为「✅ 已实施」。

### #DEP-3 — 传递依赖总数偏多

- **位置**：[Cargo.lock](../Cargo.lock) 共 365 个 crate
- **问题**：直接依赖 57 个（`[dependencies]` 38 + `[dev-dependencies]` 17 + `[build-dependencies]` 2，对一个数据库项目算克制），传递依赖膨胀至 ~308。主要来自 tokio / reqwest+hyper+rustls / naga(gpu) / criterion+proptest+loom(dev)
- **当前影响**：低。Rust 生态细粒度 crate 拆分的正常结果，不等于过度依赖；但增加编译时间与供应链审计面
- **建议**：可选清理（关闭非必要 default feature 如 gpu），不做强制要求
- **状态**：📋 待讨论（可选优化）

### #FUZZ-1 — cargo-fuzz 在 Windows MSVC 下因 sancov 符号链接失败无法运行

- **位置**：[fuzz/Cargo.toml](../fuzz/Cargo.toml)、[fuzz/fuzz_targets/protocol_filter.rs](../fuzz/fuzz_targets/protocol_filter.rs)
- **问题**：`cargo +nightly fuzz run -s none protocol_filter` 在 Windows MSVC 下链接失败。libfuzzer-sys 运行时未提供 sancov 覆盖率符号（`__stop___sancov_pcs`、`__sanitizer_cov_pcs_init`），导致 LNK2001/LNK1120（17 个未解析外部命令）。移除 `cdylib` crate-type 后仍失败（fuzz binary 自身缺符号）。
- **当前影响**：铁律 29 阶段 4 的标准 cargo-fuzz smoke run 无法在本机 Windows MSVC 环境执行。这是 **Windows MSVC + libfuzzer-sys 已知平台限制**，非 PKS-DB 代码缺陷；Linux/WSL 下 cargo-fuzz 可正常运行。
- **缓解措施（已实施）**：fuzz harness 逻辑已固化为确定性对抗性语料库测试 [protocol_fuzz_corpus_tests.rs](../tests/protocol_fuzz_corpus_tests.rs)，覆盖深度嵌套/数值边界/非法 UTF-8/随机字节等对抗性输入，stable toolchain + Windows CI 可运行。
- **建议方案**：长期在 WSL/Linux CI 节点运行 `cargo +nightly fuzz run protocol_filter -- -max_total_time=60`（fuzz harness 已就绪、已通过 check 编译验证，仅需 Linux 链接环境）。
- **状态**：📋 待排期（CI Linux 节点）

---

## 七、讨论记录模板

新发现的技术债务或设计决策请按以下格式追加：

```markdown
### #编号或标识 — 简要描述

- **位置**：[文件和行号](../path/to/file)
- **问题**：描述问题本质
- **当前影响**：对功能/性能/安全的具体影响
- **建议方案**：一个或多个可选方案
- **决策**：最终决定（如已决定）
- **状态**：待讨论 / 已决策 / 已排期 / 已实施
```

---

> **创建日期**：2026-06-24
> **最后更新**：2026-07-03（源码逐项核对 + 修复 #DEP-4/#100 两个真 bug，共移除 10 项已解决/不存在条目）
> **来源审计**：`docs/NON_CRYPTO_AUDIT_2026-06-23.md`
