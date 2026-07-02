# 技术债务讨论文档

> **目的**：集中记录所有已知技术债务和设计决策类待议事项，供后续版本迭代讨论优先级。
> **来源**：`docs/NON_CRYPTO_AUDIT_2026-06-23.md` 审计交叉验证后分离出的非紧急项
> **维护规则**：发现新的设计决策类问题或技术债务时，追加到本文档对应分类下

---

## 一、架构层技术债

### A1 — GPU OnceLock 全局单例无法释放/重建

- **位置**：[public_api.rs](file:///d:/UGit/nnd-all/pks-db/src/storage/gpu/public_api.rs) `GPU_CTX: OnceLock<Result<GpuContext, String>>`
- **问题**：`OnceLock` 一旦初始化就无法释放或重建。GPU 上下文在驱动崩溃/Hot-reload 场景无法重启
- **当前状态**：标注 `STATIC_OK`，当前无重建需求
- **建议方案**：改为 `Arc<RwLock<Option<GpuContext>>>` 支持 `release_gpu_ctx()` 显式释放
- **风险**：影响所有 `get_gpu_ctx()` 调用点，返回类型变化，需逐一适配

---

## 二、安全/权限类

### #72 — actuate 操作无用户身份鉴权

- **位置**：MCP actuate 接口
- **问题**：当前仅有 target 字符串过滤（输入校验），无用户身份鉴权体系
- **决策**：以插件形式后续实现完整的 MCP 权限体系
- **临时缓解**：建议部署层网络隔离（如仅绑定 localhost），增加 `actuate_enabled` 配置开关默认 false

### #74 — 环境变量白名单默认全开放

- **位置**：MCP 环境变量白名单
- **问题**：当前默认行为允许所有操作类型，包括 delete/drop/actuate 等危险操作
- **决策**：#72 插件体系同步解决，插件注册时声明所需操作权限
- **当前**：默认行为维持不变，标注为技术债

---

## 三、算法/精度类

### #115 — SM9 verify 在多消息连续调用场景间歇性失败

- **位置**：`src/crypto/sm9/sign.rs` verify()，疑似 `src/crypto/sm9/pairing/mod.rs` 的 MILLER_LINE_CACHE
- **现象**：单消息 sign+verify 全部通过；同一密钥对 5 条消息连续 sign+verify 时 verify 偶发 0/N 失败
- **疑似根因**：SM9 配对模块有 3 个全局 `Mutex<Vec<...>>` 缓存——
  - `MILLER_LINE_CACHE`（pairing/mod.rs:243）— 最大嫌疑
  - `GT_FIXED_POW_CACHE`（wrap.rs:32）
  - `G_PRECOMP_CACHE`（key.rs:23）
  缓存 key 碰撞或值被意外修改，导致后续调用返回错误的配对值
- **复现**：`tests/sm9_signature_coverage_tests.rs::sm9_multiple_signatures_are_all_verifiable`
  （当前测试已放宽为只断言 sign_ok >= 3，不依赖 verify 成功）
- **影响**：SM9 签名验签的可靠性，可能影响生产环境批量验证
- **状态**：待调查（需 debug MILLER_LINE_CACHE 的 key 匹配与并发安全）
- **分类**：算法/精度 + 并发模型（缓存污染）

### #92 — 搜索结果排序用排名倒数 `1/(i+1)` 替代向量相似度

- **位置**：搜索结果排序
- **问题**：排名倒数 `1/(i+1)` 比 id hash 好，但仍非真正的向量相似度
- **评估**：如果实现向量相似度成本过高，当前方案可接受
- **状态**：标注为已知近似方案

### #98 — dim%m!=0 时 debug_assert + error 但继续编码

- **位置**：turbo_quant 量化编码
- **问题**：`dim % m != 0` 时用 `debug_assert`（release 下不生效）+ error 日志但仍继续编码
- **建议**：在**配置初始化时**（非编码热路径）校验 `dim % m == 0`，不满足则拒绝创建索引
- **状态**：待实施

### #100 — 非法码值 dequantize 返回 0.0

- **位置**：turbo_quant 反量化
- **问题**：非法码值加了 warn 日志但仍返回 0.0（dequantize 签名返回 f32，无法返回 Result）
- **评估**：可接受（签名约束），但应在 `quantize` 入口校验码值范围
- **状态**：待实施

---

### #QF-1 — QuotientFilter::delete 采用 O(n) 重建式实现

- **位置**：`src/storage/quotient_filter.rs::QuotientFilter::delete`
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

### #116 — GPU compute shader `sm2_scalar_mul.comp` mod_mul 约简错误

- **位置**：`shaders/sm2_scalar_mul.comp` 第 125-159 行 `mod_mul` 函数
- **现象**：GPU 标量乘法返回完全错误的结果（与 CPU `curve.scalar_mul` 不一致），
  导致 SM2 批量验签全部失败（合法签名被错误拒绝）
- **根因**：512-bit 乘积的 modular reduction 缺失 `2^256 mod p` 权重因子。
  当前实现把高 256 位 `h` 反复减 `p` 得到 `h' = h mod p`，然后直接返回 `(low + h') mod p`。
  正确结果应为 `(low + h' * (2^256 mod p)) mod p`。这等于完全忽略了高半部的位权重。
- **影响**：`batch_sm2_scalar_mul` 在 GPU 可用时返回错误结果（CPU fallback 正确）。
  SM2 批量验签的 GPU 路径不可用，当前由 `gpu_verify.rs` 使用 CPU 标量乘 + rayon 并行替代。
- **修复方案**：实现 SM2 专用快速约简（利用 p 的特殊形式 `p = 2^256 - δ`，
  其中 `δ = 0x1_0000_0001_0000_0000_0000_0000_0000_0000_0001_0000_0001`），
  或使用 Barrett/Montgomery reduction
- **验证**：修复后需通过 KAT 测试（`batch_sm2_scalar_mul` 结果与 `curve.scalar_mul` 一致）
- **状态**：待修复（SM2 验签暂走 CPU 并行路径，正确性不受影响）
- **分类**：算法/精度（GPU kernel 数学错误）
- **发现日期**：2026-06-28

---

## 四、并发模型类

### #87 — KG 字段无内部锁，靠 `&mut self`

- **位置**：Knowledge Graph 结构体
- **问题**：字段操作靠外部 `&mut self` 保证独占，非 Sync
- **评估**：Rust 类型系统保证独占，可接受。但应在结构体文档中明确"非 Sync，跨线程共享需 `Arc<Mutex<>>`"
- **状态**：文档约束可接受

### #89 — search 同时使用 `&mut self` + 内部 Mutex

- **位置**：搜索接口
- **问题**：`search` 签名用 `&mut self`（外部排他）同时内部还有 `Mutex`（双重锁），设计不一致
- **评估**：可工作但设计不统一，长期应统一为内部锁（`&self`）
- **状态**：标注为已知技术债

### #110 — EqualityIndex 靠外部 Mutex

- **位置**：等值索引
- **问题**：索引结构无内部锁，并发安全依赖调用方在外层加锁
- **评估**：与 #87 同类，文档约束可接受
- **状态**：文档约束

### #111 — RangeIndex 靠外部 Mutex

- **位置**：范围索引
- **问题**：同 #110
- **状态**：文档约束

---

## 五、工程/文档类

### #25 — 测试中修改全局原子后未恢复原值

- **位置**：[gpu_threshold_rl.rs](file:///d:/UGit/nnd-all/pks-db/src/storage/gpu/gpu_threshold_rl.rs)
- **问题**：测试修改全局状态后不恢复，可能导致测试间污染
- **修复**：已使用 Drop guard 保存并恢复 `GPU_SM2_VERIFY_THRESHOLD` / `GPU_SM3_HASH_THRESHOLD` / `GPU_SM9_VERIFY_THRESHOLD`，测试函数已去除 `test_` 前缀
- **状态**：已实施

### #116 — env_override 全局环境变量导致并行测试污染（已修复）

- **位置**：[src/config/env_override.rs](file:///f:/datachain/pks-db/src/config/env_override.rs)
- **问题**：`apply_env_overrides()` 内部直接调用 `std::env::var()` 读取全局环境变量，
  导致集成测试 `config_coverage_tests.rs` 在并行运行时相互污染
  （一个测试设置的环境变量被另一个测试读到，造成断言失败）
- **原始缓解**：使用 `serial_test` crate 的 `#[serial]` 宏强制串行化 env 测试 + `unsafe { std::env::set_var() }`
- **根本修复**（2026-06-26 实施）：
  - 新增可注入的 `EnvReader` trait + `StdEnv` 实现
  - `apply_env_overrides()` 保持原签名（内部转发 `apply_env_overrides_with(config, &StdEnv)`）
  - 新增 `apply_env_overrides_with<R: EnvReader>(config, &R)` 接受任意 `EnvReader`
  - 所有 `apply_*_env` 函数和 `read_env` 改为泛型 `<R: EnvReader>`
  - 测试改用 `MockEnv`（纯内存 `HashMap`），完全不碰真实环境变量
- **收益**：
  - 测试从"强制串行"变为"全并行"（19 测试 0.00s）
  - 消除 `unsafe { std::env::set_var() }` 代码
  - 移除 `serial_test` 外部依赖
  - 符合项目实例化架构（不回退到全局状态）
- **状态**：已实施 / 已验证

### #47 — 字段重命名 `unsigned_count` vs 文档中的 `pending_count`

- **位置**：文档与代码不一致
- **问题**：代码中字段名为 `unsigned_count`，但相关文档声称改成了 `pending_count`
- **修复**：更新审计文档描述以匹配实际代码
- **状态**：文档修正

### #123 — `from_config` 插件加载失败 log-and-continue

- **位置**：插件配置加载
- **问题**：`from_config` 加载插件失败时记录日志继续运行，不暴露失败信息给调用方
- **评估**：`with_defaults` 已用 expect，`from_config` 用于用户配置场景，log-and-continue 可接受（用户可能故意只注册部分插件）
- **建议**：在返回的 registry 上暴露 `missing_plugins()` 方法供健康检查
- **状态**：建议但非强制

---

## 六、供应链/依赖类

> **来源**：[quality-assessment-2026-06-25.md](code-quality/quality-assessment-2026-06-25.md) §2.6 供应链安全（40/100）
> **标注规则**：认领修复前在此声明「🔧 修复中（会话/日期）」，避免重复处理；完成后改为「✅ 已实施」。

### #DEP-1 — crypto-bigint 锁定 yanked 版本 0.7.3

- **位置**：[Cargo.toml](../../Cargo.toml) L72 `crypto-bigint = "0.7"`，[Cargo.lock](../../Cargo.lock) L373 锁定 `0.7.3`
- **问题**：crates.io 上 0.7.0 ~ 0.7.4 全部 Yanked，仅 0.7.5 可用。当前 lock 锁定的 0.7.3 虽能本地编译，但新构建/CI 全新拉取会失败，且 yanked 版本不再有安全补丁
- **当前影响**：CI 全量重建、新贡献者首次 `cargo fetch`、Docker 构建均存在失败风险
- **使用范围**：仅 [safegcd.rs](../../src/crypto/safegcd.rs) 一处，用 `Uint<4>::from_words` / `Odd::new` / `invert_odd_mod`，均为 0.7 track 稳定 API，0.7.3 → 0.7.5 二进制兼容
- **修复方案**：`cargo update -p crypto-bigint --precise 0.7.5`（Cargo.toml 版本要求 `0.7` 无需改动）
- **状态**：✅ **已实施（2026-06-25）** — 0.7.3 → 0.7.5，cargo check + 6 个 safegcd 测试（含 1024 点 KAT）通过，详见 [some-question.md](code-quality/some-question.md)

### #DEP-2 — bincode 1.3.3 永久停止维护

- **位置**：原 [Cargo.toml](../../Cargo.toml) L58 `bincode = "1.3"`；13 个源文件引用（核实后真实 crate 调用仅 6 处：saga 2 + config 2 + schema 2，其余为注释/常量/死代码）
- **问题**：维护者 stygianentity 于 2025-12-16 发布 bincode 3.0.0（仅含编译错误的终止声明），宣布永久停止开发。社区已审计确认 1.3.3 源码本身安全（非供应链投毒），但**未来无任何安全补丁**
- **当前影响**：~~中等~~ **已消除**（bincode crate 完全移除）
- **替代方案**：采用 postcard 1.1（serde 兼容、no_std、wire format 已冻结、活跃维护、无 RUSTSEC 记录）
- **实施细节**：
  - 新增 `pks_codec.rs` 60 行薄适配层（铁律 14 智能适配器模式），隔离底层 wire format
  - 6 处真实调用 + 1 处死代码 + 1 处 error variant 全部切换到 `pks_codec::`
  - 保留 FORMAT_BINCODE=0x01 / FORMAT_V2=0x02 常量（PKS-DB 双模式数据库特性，不依赖 crate）
  - 零向后兼容包袱（项目无旧数据）
- **状态**：✅ **已实施（2026-06-25）** — `cargo check --lib` 0 error 0 warning，saga 测试 3 passed。详见 [some-question.md](code-quality/some-question.md)

### #DEP-4 — field_index 对自描述数据索引格式不匹配（预先存在 bug）

- **位置**：[src/storage/bitcask/field_index/manager.rs:55-88](../../src/storage/bitcask/field_index/manager.rs) `insert_record_bincode`
- **问题**：`LegacyWireCursor`（原 `BincodeCursor`）按 bincode v1 wire format 解码（u64 长度前缀），但 FORMAT_BINCODE 标识的自描述行实际是新自研格式（u32 num_fields + u16 name_len + CompactValue）。两者格式不匹配，field_index 对自描述数据的字段索引扫描可能静默失败
- **发现时机**：bincode crate 替换过程中通过上帝视角审查发现
- **当前影响**：中。FORMAT_BINCODE 路径（schema 缺失场景）的字段索引可能失效；V2 格式路径不受影响
- **状态**：📋 **待排期** — 非本次 bincode 替换引入，独立 bug，需修复 LegacyWireCursor 的解码逻辑使其匹配新自研格式

### #DEP-3 — 传递依赖总数偏多

- **位置**：[Cargo.lock](../../Cargo.lock) 共 321 个 crate
- **问题**：直接依赖 42 个（对一个数据库项目算克制），但传递依赖膨胀至 ~299。主要来自 tokio / reqwest+hyper+rustls / naga(gpu) / criterion+proptest+loom(dev)
- **当前影响**：低。Rust 生态细粒度 crate 拆分的正常结果，不等于过度依赖；但增加编译时间与供应链审计面
- **建议**：可选清理（去 once_cell、关闭非必要 default feature 如 gpu），不做强制要求
- **状态**：📋 待讨论（可选优化）

### #FUZZ-1 — cargo-fuzz 在 Windows MSVC 下因 sancov 符号链接失败无法运行

- **位置**：[fuzz/Cargo.toml](../../fuzz/Cargo.toml)、[fuzz/fuzz_targets/protocol_filter.rs](../../fuzz/fuzz_targets/protocol_filter.rs)
- **问题**：`cargo +nightly fuzz run -s none protocol_filter` 在 Windows MSVC 下链接失败。libfuzzer-sys 运行时未提供 sancov 覆盖率符号（`__stop___sancov_pcs`、`__sanitizer_cov_pcs_init`），导致 LNK2001/LNK1120（17 个未解析外部命令）。移除 `cdylib` crate-type 后仍失败（fuzz binary 自身缺符号）。
- **当前影响**：铁律 29 阶段 4 的标准 cargo-fuzz smoke run 无法在本机 Windows MSVC 环境执行。这是 **Windows MSVC + libfuzzer-sys 已知平台限制**，非 PKS-DB 代码缺陷；Linux/WSL 下 cargo-fuzz 可正常运行。
- **缓解措施（已实施）**：fuzz harness 逻辑已固化为确定性对抗性语料库测试 [`tests/protocol_fuzz_corpus_tests.rs`](../../tests/protocol_fuzz_corpus_tests.rs)，覆盖深度嵌套/数值边界/非法 UTF-8/随机字节等对抗性输入，stable toolchain + Windows CI 可运行，2 passed / 0 failed。
- **建议方案**：长期在 WSL/Linux CI 节点运行 `cargo +nightly fuzz run protocol_filter -- -max_total_time=60`（fuzz harness 已就绪、已通过 check 编译验证，仅需 Linux 链接环境）。
- **状态**：📋 待排期（CI Linux 节点）

---

## 七、讨论记录模板

新发现的技术债务或设计决策请按以下格式追加：

```markdown
### #编号或标识 — 简要描述

- **位置**：[文件和行号](file:///path/to/file)
- **问题**：描述问题本质
- **当前影响**：对功能/性能/安全的具体影响
- **建议方案**：一个或多个可选方案
- **决策**：最终决定（如已决定）
- **状态**：待讨论 / 已决策 / 已排期 / 已实施
```

---

> **创建日期**：2026-06-24
> **最后更新**：2026-06-24
> **来源审计**：`docs/NON_CRYPTO_AUDIT_2026-06-23.md`
