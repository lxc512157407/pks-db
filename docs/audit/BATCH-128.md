# BATCH-128：PAX 热区 TTL 冷区收敛调度器装配（`[storage].auto_ttl`）

> 2026-10-23。清偿 HANDOFF-2026-10-23 §三-1 剩余半边（pk_compactor 半边已由
> 9e8b964d 于 2026-10-08 按方案②装配，本批收编 `start_ttl_scanner`）。
> 用户拍板（2026-10-23）："1,2,3,4 一起做不留活茬，该立案立案该优化优化"。

## 一、交叉验证（动手前，全部留证）

| 面 | 检索 | 结果 |
|---|---|---|
| 调用面 | 全仓穷尽 grep `start_ttl_scanner` | 仅定义 `backend_tiered.rs:195` + 注释 + 2 个测试直调——**零生产调用**属实 |
| 语义 | 读 `:195-246` 线程体 | `collect_evictable`（TTL 过期 + ref 归零）→ 按 table 分组 → `rotate_hot_to_cold`——**过期 key 旋转冷区（数据不删）**，治理热区水位；HANDOFF 原表述「TTL 过期删行的手表」**是错的**，RESP 层删行另有独立 sweeper（`pks-resp dispatch.rs:216` + serve ticker），无缺口 |
| 可装配性 | 函数签名 | 原 `self: &Arc<Self>` **crate 外不可调**（装配层只有 trait 弧）——须先签名对齐 |
| 样板 | `9e8b964d` 足迹 | `[storage.auto_compaction]` 配置门控全链（subconfigs + builder + 模板 + 测试，322 行/7 文件）——本批同款复用 |

## 二、实现

### 2.1 签名对齐（`backend_tiered.rs`）

`start_ttl_scanner(self: &Arc<Self>, interval)` → `start_ttl_scanner(&self, storage:
Arc<dyn StorageBackend>, interval)`：`&self` + trait 弧参数 + 线程内 upgrade→downcast，
与 `start_pk_compactor`/`start_cold_gc` 同款。crate 内直调点 2 处随签名更新
（`mod_tests.rs` / `ttl_scanner_repro.rs`，注意 `Arc<dyn ...>` 须显式 `dyn`——Rust 2024
edition E0782）。

### 2.2 配置段（`pks-config/src/subconfigs.rs`）

`[storage.auto_ttl]`：`enabled`（默认 **false**，opt-in 零行为变更）+ `interval_secs`
（默认 600 = 10min；rotate 是 O(N) 表级操作与前台写抢锁，冷区收敛时效要求低）。
serde(default) 空段全默认；文档注释钉死语义边界（旋转冷区 ≠ 删行）。

### 2.3 builder 装配（`pks-engine/src/builder/builder_build.rs`）

`start_auto_ttl_if_enabled`（`start_auto_compaction_if_enabled` 同款）：build 末读
config_holder → 非 Pax 跳过 → `start_ttl_scanner`。位置在 recover 之后（首轮扫描
须看得见恢复注册的表）、auto_compaction 之后。

### 2.4 模板（`config/pks.toml.example` / `config/production.toml.example`）

pks 模板默认关 + 语义边界注释；production 模板建议开（带 TTL 列的表持续写入时，
过期 key 滞留热区挤占行存缓冲——A5 水位纪律；纯聚合/无 TTL 场景保持关）。

### 2.5 测试

- config：`auto_ttl_defaults_anchor_and_toml_roundtrip`（默认关锚 + TOML 往返 +
  serde 空段）；config 203 + 3 新 = 206 面全绿。
- engine builder：`auto_ttl_disabled_by_default_builds_clean` +
  `auto_ttl_enabled_build_smoke`（装配面契约；rotate 收敛行为由 storage 侧
  `ttl_scanner_repro` 已有测试覆盖，不双写墙钟 flaky）。
- storage：`ttl_scanner_starts_and_exits_on_drop`（签名更新后绿）+
  `ttl_scanner_repro` 集成测试绿。

## 三、能力边界（诚实登记）

- 本调度器**不删数据**：过期 key 旋转冷区后仍在（列存可查）。「过期即删」语义
  属 RESP 层 sweeper / 未来 TTL 列 DELETE 策略（另案）。
- `collect_evictable` 的「TTL 过期」指**热区条目元数据**（`hot_region` manager 的
  meta.is_expired），与列 TTL 列语义的对接面以 hot_region 注册时机为准。
- spawn 失败（线程耗尽）仅 error 日志不 panic——与 compactor/cold_gc 同款降级。

## 四、验证

| 面 | 结果 |
|---|---|
| `cargo test -p pks-config --lib auto` | 3/3 绿（含新锚定） |
| `cargo test -p pks-engine --lib auto_ttl` | 2/2 绿 |
| `cargo test -p pks-storage --lib ttl_scanner` | 1/1 绿（签名更新后） |
| `cargo check -p pks-storage --test ttl_scanner_repro` | 绿 |
| `cargo check -p pks-config -p pks-engine` | 绿 |

**既有红登记（非本批引入，干净 HEAD worktree 同红）**：`pax_v4_dict_tests.rs`
缺 `ColumnBlock.gin` / `PaxBlock.sorted_by_pk` 字段初始化——同事加字段未同步该
测试，属其 WIP 域，未代修。
