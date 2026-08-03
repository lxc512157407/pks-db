# 审计报告 26 — auto_embed + gpu + approximate_query（自动嵌入 + GPU 加速 + 近似查询）

**范围**：`src/storage/{auto_embed,gpu,approximate_query}`，~28 文件 ~2600 行。
**基线**：master @ 14e094de。
**审查方法**：子代理逐行全读 + 主代理亲自核验全部 🔴/🟠。
**连接**：auto_embed 默认 DummyProvider 向生产向量索引注入向量（executor/state.rs:197 → utils.rs:155-213）；GPU distance_gpu.rs 在 live 向量距离路径。

---

## 保留勿动

| 项 | 位置 | 说明 |
|---|---|---|
| approx_count 方差公式正确 | `approximate_query/aggregation.rs:149-160` | 用解析公式 `N·(1-p)/p`，对均匀计数正确 |
| sm3_gpu 仍接线 | `gpu/public_api.rs:214` | `with_gpu_lock(\|ctx\| ctx.batch_sm3_hash(messages))` — 非死代码（与 sm_gpu/topk_gpu 不同） |
| upload_buffer_u32 有预检 | `gpu/buffer_ops.rs:253-292` | 检查 `buffer_mem` 复用已有内存，**无**双绑定 bug（与 upload_buffer f32 对比） |

---

## 🔴-1 — upload_buffer 双绑定 + 内存泄漏（live GPU 向量距离路径）

**位置**：`src/storage/gpu/buffer_ops.rs:68-106`

**缺陷双联**：

1. **双绑定（Vulkan 规范违反）**：
   - `create_buffer`（:42-64）已 `allocate_memory`(:54) + `bind_buffer_memory(buf, memory, 0)`(:58)
   - `upload_buffer`（:68-106）再次 `allocate_memory`(:79) + `bind_buffer_memory(buf, memory, 0)`(:95) — **对同一 buf 二次绑定**
   - Vulkan 规范禁止二次 bind_buffer_memory；ash/驱动通常返回 `ERROR_TOO_MANY_OBJECTS`
   - 后果：`upload_buffer` 在 :96 返回 Err → GPU 距离计算失败 → **永久 CPU 回退**

2. **内存泄漏（成功+错误路径）**：
   - 成功路径：:104 `self.buffer_mem.write().insert(buf.as_raw(), memory)` 覆盖 create_buffer 的原始 memory → 原始分配**孤立泄漏**
   - 错误路径：:96 bind Err 或 :100 map Err 时，:79 分配的 memory **从不 free_memory**

**调用方**（live 路径）：`distance_gpu.rs:93-94`（batch_distance_l2）、`:142-143`（batch_distance_cosine）→ `public_api.rs:57`

对比 `upload_buffer_u32`（:253-292）**无此 bug**——它先检查 `buffer_mem` 复用已有内存。

| 反证 | 结论 |
|---|---|
| create_buffer 可能不绑定 | :54-59 确认 allocate_memory + bind_buffer_memory — **已绑定** |
| 二次 bind 可能被 Vulkan 允许 | Vulkan 规范 Vk-10.2 "Binding Memory"：buffer 一旦绑定不可再绑——违规 |
| upload_buffer 可能不被 create_buffer 的 buf 调用 | distance_gpu.rs:87-94 确认 create_buffer → upload_buffer 同一 buf 传入 |
| GPU 可能默认禁用 | 需 GPU feature。但 feature 启用时此 bug 使 GPU 距离计算**必然失败** |

**无法反证**。修复：upload_buffer 复用 create_buffer 已绑定的 memory（如 upload_buffer_u32 那样查 buffer_mem），或 create_buffer 不预绑定。

---

## 🔴-2 — DummyProvider 非确定性 salt + 持久化向量 → 重启后向量索引静默损坏

**位置**：
- `auto_embed/config.rs:39-41` — 默认 `enabled:true, provider_type:"dummy"`
- `auto_embed/provider.rs:88-107` — `DummyProvider::new()` 调 `generate_salt()`
- `provider.rs:95-107` — salt = `FNV-1a( SystemTime::now().nanos ‖ AtomicU64 counter )`
- `provider.rs:120-147` — `hash_to_vector` 用 `salt ‖ dim_index ‖ text` 生成向量
- `executor/state.rs:197` — `AutoEmbedManager::new_dummy(256)` 每次 executor 初始化调用
- `executor/utils.rs:155-213` — `auto_embed_if_needed` 注入 `$vector` → `index_vector_if_present`

**缺陷链**：
1. DummyProvider 是**默认** provider（config.rs:41），零配置开箱即用
2. salt 每次 `new()` 随机（SystemTime + counter）→ **每次进程重启 salt 不同**
3. 同一文本在不同 salt 下生成**完全不同的向量**
4. `$vector` 作为记录字段持久化到 bitcask（含向量索引 save_store，报告 19 已确认）
5. **重启后**：加载的旧记录向量用旧 salt；新插入用新 salt → 同一索引内两种不可比较的向量共存
6. cosine/L2 距离在新旧向量间**无意义** → 搜索返回垃圾结果

**非语义性**是已知设计权衡（注释 config.rs:35-38 "开箱即用…如需语义级嵌入切换 RemoteProvider"）。**Bug 是非确定性**：salt 应为固定常量或确定性派生（如从表名/字段名 hash），而非 SystemTime 随机。

| 反证 | 结论 |
|---|---|
| 向量可能重启时重建 | $vector 是记录字段，持久化在 bitcask；向量索引 save_store 持久化（报告 19）。重启加载旧向量，不重新 embed 已有记录 |
| DummyProvider 可能非默认 | config.rs:41 `provider_type:"dummy"` 是 Default impl——**是默认** |
| salt 可能在 new() 内固定 | provider.rs:91 `Self::generate_salt()` 每次调 new 都生成新 salt — 非固定 |
| 跨重启可能同进程 | 每次 `executor/state.rs:197` `new_dummy(256)` 新建 → counter 从 0 重置 + SystemTime 变化 → 不同 salt |

**无法反证**。修复：salt 改为固定常量（如 `const DUMMY_SALT: u64 = ...`）或从确定性种子派生（如 hash of table+field name）。

---

## 🟠 级

| ID | 位置 | 说明 | 反证 |
|---|---|---|---|
| 🟠-1 | `gpu/buffer_ops.rs:349-372` `wait_fence`/`submit_and_wait` | `wait_for_fences(&[fence], true, u64::MAX)` 无限超时。submit_and_wait 在每次 dispatch 调用（distance_gpu.rs:110,165；reduce_gpu.rs:122,147；scan_filter_gpu.rs:172）。GPU hang/TDR 冻结整个进程。 | 可争辩 GPU hang 罕见。但 u64::MAX = ~5840 亿年，任何驱动级 hang 都永久阻塞。应设超时（如 5s）+ 返回 Err。 |
| 🟠-2 | `approximate_query/aggregation.rs:255-266,307-309` SUM/AVG CI | 采样为系统性（sampling.rs:103-108 `idx = i*step + offset`），但方差用 SRS 公式 `z·σ/√n`。对排序/聚集/周期匹配 step 的数据，系统采样的真实方差可超 SRS 估计 → 声称的 95% 置信区间**过窄**，实际覆盖率 <95%。 | SRS 假设随机均匀抽样。系统采样非均匀——当数据周期与 step 共振时最差。CI 公式与采样方法不匹配是数学事实。 |
| 🟠-3 | `gpu/distance_gpu.rs:87-114` 等 5 处 | GPU buffer 在 `?` 错误路径泄漏——create_buffer 仅在成功尾部 destroy，中间 `?` 失败泄漏所有已建 buffer。模式重复于 batch_distance_l2/cosine、reduce_gpu、scan_filter_gpu、pipelined_distance。无 RAII Drop 包裹。 | 这是 GPU 资源管理的通病。修复需引入 RAII guard 或 defer destroy。 |
| 🟠-4 | `auto_embed/presets.rs:223-243` `EmbedServiceConfig` | `#[derive(Debug, Serialize)]` 含 `api_key: Option<String>`(:228) + `secret_key`(:230)。Debug 打印到日志/tracing；Serialize 序列化到 JSON config dump。无 `#[serde(skip_serializing)]` / redacting Debug。传播到 EmbedGlobalConfig(:321) 和 TableEmbedConfig(:297)。 | api_key 进日志 = 凭据泄漏。应在 Debug/Serialize 中 redacted。 |

---

## 🟡 级

| ID | 位置 | 说明 |
|---|---|---|
| 🟡-1 | `auto_embed/presets.rs:242,257,262-293` | `max_retries: Option<u32>` 被配置接受但 `to_remote_config` 从不读取；RemoteProviderConfig(provider.rs:209-222) 无此字段；RemoteProvider::embed(:321-358) 单次 HTTP 无重试。静默忽略。 |
| 🟡-2 | `gpu/buffer_ops.rs:81-91` `upload_buffer` 溢出检查 | BUG-GPU-01 修复添加了 data_bytes > mem_reqs.size 检查（:84），但此检查在 double-bind 之后——bind 已先失败。检查顺序应提前。 |

---

## ⚪ 级

| ID | 位置 | 说明 |
|---|---|---|
| ⚪-1 | `gpu/sm_gpu.rs:150,168` `batch_sm2/sm9_scalar_mul` | **死代码**——public_api.rs:106-108,164-165 永远调 CPU 版本。GPU 方法仅注释引用（:103-105,163）。所有外部调用方走 public API 的 CPU 分支。topk_gpu.rs:86 `topk` 零调用者（含测试）。与报告 25 🔴-2 一致（GPU SM9 算法错误，当前因门控关闭而安全）。 |

---

## 系统性观察

1. **GPU 代码系统性缺陷**（🔴-1 + 🟠-1 + 🟠-3 + ⚪-1 + 报告 25 🔴-2）：GPU 模块存在算法错误（SM9 标量乘法代替配对）、资源管理缺陷（双绑定/泄漏/无 RAII/无限超时）、大量死代码（sm_gpu/topk_gpu）。**当前仅因 GPU feature 默认关闭而安全**——一旦启用即暴露。upload_buffer f32 版本有双绑定而 u32 版本没有，证明"修了一半"（与报告 20 skip_value Bool/Numeric 未修同类）。

2. **DummyProvider 设计悖论**（🔴-2）：意图是"零配置开箱即用的向量搜索"，但非确定性 salt 破坏了向量持久化一致性。这使"开箱即用"实际是"开箱即坏"——用户以为有向量搜索，实际是随机噪声。非语义性是已知权衡；非确定性是 bug。

3. **CI 公式与采样方法不匹配**（🟠-2）：近似查询的系统采样 + SRS 方差公式是统计课本经典错误——系统采样在数据有周期/聚集结构时低估方差。这是"正确公式用于错误前提"的数学缺陷。

4. **凭据泄漏**（🟠-4）：api_key 经 Debug + Serialize 传播——与 25-crypto_guard 的 KDF 弱（🟠-1）同类，属密码学卫生缺陷。

---

## 优先级矩阵

| 优先级 | ID | 问题 | 修复成本 |
|---|---|---|---|
| P0 | 🔴-1 | upload_buffer 双绑定 + 泄漏 | 低（复用 buffer_mem 如 u32 版本） |
| P0 | 🔴-2 | DummyProvider 非确定性 salt | 低（固定常量或确定性派生） |
| P1 | 🟠-1 | GPU fence 无限超时 | 低（设超时 + Err） |
| P1 | 🟠-2 | SRS CI 用于系统采样 | 中（改用系统采样方差估计或随机采样） |
| P1 | 🟠-3 | GPU buffer 错误路径泄漏 | 中（RAII guard） |
| P1 | 🟠-4 | api_key Debug/Serialize 泄漏 | 低（redacted derive） |
| P2 | 🟡-1~2 | max_retries 忽略 / 检查顺序 | 各低 |
| P3 | ⚪-1 | sm_gpu/topk_gpu 死代码 | 低（删除或标注） |

---

## 验证门

- [x] 🔴-1 buffer_ops.rs:42-64(create_buffer 已绑定) + :68-106(upload_buffer 再绑定) 已亲自读取确认
- [x] 🔴-1 upload_buffer_u32:253-292 无此 bug 已子代理确认对比
- [x] 🔴-2 config.rs:33-46(dummy 默认) + provider.rs:88-107(salt 随机) 已亲自读取确认
- [x] 🔴-2 state.rs:197(new_dummy 每次新建) 已子代理确认
- [x] 🟠-2 sampling.rs:103-108(系统采样) + aggregation.rs:263-266(SRS 方差) 已子代理读取确认
- [x] ⚪-1 sm_gpu/topk_gpu 死代码已 grep 确认 public_api 走 CPU 分支
- [x] 反证表无空行
- [x] 无生产可达 panic（所有 unwrap/expect 在 cfg(test) 内 — 子代理确认）
