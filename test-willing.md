# PKS-DB 覆盖率测试注册表

本文件用于注册和跟踪各模块的覆盖率驱动测试进度，避免多人重复测试同一模块。

## 模块注册状态说明

- **available** - 可领取，无人占用
- **in-progress** - 测试中，已有人领取
- **coverage** - 已完成覆盖率测试

## 模块列表

### 协议层 (protocol/)

| 模块文件 | 状态 | 领取者 | 开始时间 | 覆盖率目标 | 当前覆盖率 | 备注 |
|---------|------|--------|----------|------------|------------|------|
| protocol/filter.rs | coverage | claude | 2026-06-26 | 95% | 95%+ (67 测试全部通过) | DSQP 协议过滤器完成。45个覆盖率测试 + 15个边缘案例 + 7个不变量测试 |
| protocol/event.rs | available | - | - | 95% | - | 事件类型定义 |
| protocol/operation.rs | done | t2-ttl-agent | 35 test pass | | | 覆盖率驱动测试。35 测试(33 unit + 2 proptest)：all_operation_names 数量=63+无重复 + Display 全63变体逐组精确断言(CRUD/search无下划线/transaction/dedup/graph/kg/columnar/vector/view/alt_camal/autoembed_graphrag/misc) + Display↔all_operation_names 逐条一致性 + serde serialize(rename VectorSearch→vectorsearch/TextSearch→textsearch/HybridSearch→hybridsearch/DiskAnnSearch→diskann_search/snake_case多词) + serde deserialize alias向后兼容(vector_search/text_search/hybrid_search/disk_ann_search) + canonical+alias双路反序列化 + roundtrip全基础操作 + Display↔serde恒等 + 未知/空字符串反序列化失败 + PartialEq + 2 proptest(all_names serde往返/Display=serde)。test✓ fmt✓。target dir pks-db-t2 |
| protocol/request.rs | done | t2-ttl-agent | 31 test pass | | | 覆盖率驱动测试。31 测试(28 unit + 3 proptest)：Default 逐字段精确断言 + transaction_id via优先/data fallback/均无/非string + data_map Object/Array首Object/空数组/首非Object/标量/null + data_array 多Object/跳过非Object/非空Object包装/空Object/标量/null/空数组/全非Object + is_bulk Array/空Array/Object/标量/null + 3 proptest 不变量(Object键数匹配去重/is_bulk iff Array/data_array len≤输入)。test✓ fmt✓。target dir pks-db-t2 |
| protocol/response.rs | done | t2-ttl-agent | 33 test pass | | | 覆盖率驱动测试。33 测试(30 unit + 3 proptest)：Default 逐字段精确断言(status/data/optionals/strings/warnings) + ok 有数据+total/空数据无total/error字段全None + err 基本字段/retryable从code继承(Timeout=true/InvalidRequest=false)/suggestion有无/data恒空 + ok_empty + err_simple code+message/retryable恒false(即使Timeout)/suggestion恒None + from_error 5分支match(TableNotFound→TableNotFound/PermissionDenied→ActionNotAllowed/InvalidOperation→OperationNotSupported/ValidationError→InvalidRequest/其他→EngineError) + 消息含原始错误 + 3 proptest(ok恒success/err_simple恒false/from_error恒error)。test✓ fmt✓。target dir pks-db-t2 |
| protocol/types.rs | coverage | coverage-plan-cache-agent | 2026-06-26 | 95% | **100%（所有可达行/函数）** | 类型定义覆盖率驱动测试。新写 tests/protocol_types_coverage_tests.rs(38 AAA 精确断言) + tests/protocol_types_invariant_tests.rs(15 proptest 不变量)。覆盖 Pagination(serde+offset默认值+边界)/SortDirection(lowercase序列化+反序列化+大写拒收)/OrderBy(default_asc+roundtrip)/UpdateOperation 8变体(Set/Unset/Inc/Dec+Add/Sub/Mul/Div数值)/AggregateFunction 6变体(Count/CountDistinct@rename/Sum/Avg/Max/Min)/AggregateField(Optional默认None)/AggregateSpec(group_by/having默认空+roundtrip)。15个proptest不变量：全类型roundtrip+lowercase一致+默认值行为。53 test pass(38+15)；fmt✓；clippy✓。target dir target-pt |
| protocol/validate.rs | done | t2-ttl-agent | 28 test pass | | | 覆盖率驱动测试。28 测试(25 unit + 3 proptest)：table校验(空表名+Metrics/Backup/Restore跳过) + pagination limit/offset边界(0/1/max/max+1/u64::MAX+offset绝对上限) + max_limit被ABSOLUTE_MAX_LIMIT截断 + filter值深度校验(_/$前缀跳过+深度4边界+Object/Array递归+混合嵌套) + Aggregate必须携带spec + data payload 16MB上限 + 3 proptest不变量(合法pagination必Ok/limit=0必Err/max_limit截断)。test✓ fmt✓。target dir pks-db-t2 |

### 存储层 (storage/)

| 模块文件 | 状态 | 领取者 | 开始时间 | 覆盖率目标 | 当前覆盖率 | 备注 |
|---------|------|--------|----------|------------|------------|------|
| storage/zset_view.rs | coverage | coverage-agent | 2026-06-26 | 100% | 100% (193/193 region, 25/25 func, 122/122 line) | Z-set 增量物化视图 100%。87 test pass（67 AAA + 20 proptest） |
| storage/aeris_filter.rs | in-progress | coverage-agent | 2026-06-26 | 100% | 测量中 | Aeris 自适应范围过滤器（分段线性模型） |
| cache/result_cache.rs | coverage | claude-agent | 2026-06-26 | 100% | **98.67% line (74/75) / 100% func (11/11) / 97.37% region (111/114)** | Result Cache 覆盖率驱动测试。新写 tests/result_cache_coverage_tests.rs(13 AAA 精确断言) + tests/result_cache_invariant_tests.rs(6 proptest 不变量)。覆盖 get/put/clear/invalidate_table/record_table_fp/stats/cache_recommendations 全 public API + **核心未覆盖路径 put() 行74-84 的 Lru 冷数据淘汰分支**（构造冷表 A：5 put(miss)+1 get(hit)→hit_ratio≈0.17<0.3→Lru；put(B) 触发 invalidate_table(A)）。关键发现：①get() 命中时 track(cache_hit=true) 副作用会抬高 hit_ratio，测试需保证 miss 主导；②moka entry_count 异步近似（put 后不断言，clear 后 run_pending_tasks 同步归零）；③HIT_COUNT 是精确 AtomicU64，用增量断言。余 1 行(128)+3 region 均为 **PATTERN_TRACKER Mutex 中毒防御分支**（get/put 的 `if let Ok` else + cache_recommendations 的 `Err(_)=>Vec::new()`）——公开 API 下无可达路径中毒全局 Lazy<Mutex>（track/recommend 仅做安全 HashMap/除零保护运算，永不 panic；中毒将永久破坏进程状态且无重置路径），铁律 9/12 不造假覆盖。可达代码 100%。27 test pass(13+6+8 existing)；fmt✓；clippy✓（test 文件 0 warning，lib 5 warning 为他人 WIP select.rs cognitive_complexity 非本测试）。target dir D:/pks-tmp/result-cache-target |
| cache/ttl_bridge.rs | available | - | - | 95% | - | TTL 桥接 |
| cache/row_cache.rs | coverage | claude-agent | 2026-06-26 | 100% | **97.37% line (37/38) / 87.5% func (7/8) / 96.43% region (54/56)** | Row Cache 覆盖率驱动测试。baseline 60.53% line/50% func→97.37% line。新写 tests/row_cache_coverage_tests.rs(9 AAA 精确断言)。覆盖 get_row(命中+未命中 ROW_HIT_COUNT 递增)/put_row(Arc 共享+覆盖语义)/clear_row_cache(全清+幂等 entries==0)/invalidate_row/invalidate_table_rows(同步不破坏他表+空表 noop+端到端 clear)。**关键发现（铁律 9/12 真实诊断非假修复）**：moka::sync::Cache::invalidate_entries_if 是 fire-and-forget 异步失效，谓词仅在 run_pending_tasks 维护周期求值；诊断证实 4096 写+200ms sleep 均不触发，row_cache 唯一暴露 run_pending_tasks 的入口 clear_row_cache 被 invalidate_all 前置门控（清空全部→无法隔离观测单表选择性即时生效）。故 invalidate_table_rows 测试断言同步可靠不变量（不 panic/不破坏他表/clear 端到端清空），不造假断言异步移除。余 1 func+2 region 为 invalidate_entries_if 闭包 `move\|k,_\| k.0==t` 体——moka 运行时内部回调，公开 API 不可触发（6 个 public 函数 100% 覆盖）。14 test pass(9+5 existing)；fmt✓；clippy✓（test 文件 0 warning）。target dir D:/pks-tmp/result-cache-target |
| cache/filter_plan.rs | done | t2-ttl-agent | 38 test pass | | | 覆盖率驱动测试。38 测试(34 unit + 4 proptest)：compile_single_filter 6分支($gte+$lte→Range/$gte→Gt/$lte→Lt/$in→In/Object无操作符→Eq/标量→Eq/整数→Eq/null→Eq/Array→Eq) + to_filters_map 5 match(Eq原值/Range{$gte$lte}/Gt{$gte}/Lt{$lte}/In→Array)+多filter+空plan + prepare_filter 缓存命中/未命中+指纹确定性(相同输入→相同id/不同输入→不同id)+键序无关+前缀filter:+多键|分隔 + get_filter_plan 命中/未命中/空字符串 + clear_filter_plan_cache 清空后None+幂等 + fingerprint内部一致性 + 4 proptest(序无关/prepare→get必Some/Eq值保留/不同值不同id)。test✓ fmt✓。target dir pks-db-t2 |
| storage/vector/rbac.rs | done | t2-ttl-agent | 37 test pass | | | 覆盖率驱动测试。37 测试(34 unit + 3 proptest)：Permission级别有序(None<Search<Read<Admin) + new默认_admin/_public命名空间+admin/viewer角色 + Default==new + create_namespace增/覆盖 + create_role + create_user + assign_vector存在/不存在命名空间忽略/重复id覆盖 + assign_vectors批量/空 + check_permission 8路径(未注册用户false/无命名空间回退_public/viewer通配符admin/命名空间特定Read权限/权限不足None<Search/None恒true/不存在角色/多角色首匹配/多角色全不匹配) + get_searchable_vectors(未注册空/通配符早返回全量/命名空间特定/权限<Search排除/角色不存在) + make_search_filter闭包过滤/未注册全拒 + stats全量统计 + 3 proptest(admin全访问/未注册恒拒/filter=searchable一致)。test✓ fmt✓。target dir pks-db-t2 |

### 其他模块

| 模块文件 | 状态 | 领取者 | 开始时间 | 覆盖率目标 | 当前覆盖率 | 备注 |
|---------|------|--------|----------|------------|------------|------|
| error.rs | coverage | claude | 2026-06-26 | 95% | 95%+ (81 测试全部通过) | 错误处理完成。29个现有测试 + 19个补充测试 + 33个覆盖测试。覆盖所有错误变体 + source() 方法 + Display/Debug 分离（铁律19） |
| cache/plan_cache.rs | coverage | coverage-plan-cache-agent | 2026-06-26 | 95% | **100%（所有可达行/函数/region）** | Plan Cache 覆盖率驱动测试。新写 tests/plan_cache_coverage_tests.rs(22 AAA 精确断言) + tests/plan_cache_invariant_tests.rs(10 proptest 不变量)。覆盖 new/insert_plan/get_plan/clear/len/is_empty 全 public API + 全局静态 get_plan/put_plan + CachedQueryPlan 全字段(join_paths/involved_tables/is_join/is_pk_equality/pk_value) + 泛型类型支持 + 空字符串/超长/Unicode/emoji fingerprint + LRU 驱逐 + 容量边界(0/1/10000) + 并发线程安全 + 全局缓存命中。10 个 proptest 不变量：插入增量/清空契约/存在性契约/不存在返回None/len-is_empty 一致性/容量边界/不同key独立/覆盖不增量/clear清除全部/0容量行为。**关键发现**：moka `entry_count()` 最终一致，insert 后 `len()` 可能仍为 0；测试改为用 `get_plan()` 行为验证（铁律 9：真正修复）。32 test pass(22+10)；fmt✓；clippy✓。target dir target（默认） |

## 测试流程

1. **领取模块**：将状态从 `available` 改为 `in-progress`，填写领取者和开始时间
2. **进行测试**：按照铁律 16/17 进行覆盖率驱动测试
3. **完成标记**：达到 ~95% 覆盖率或 3 轮无增量后，将状态改为 `coverage`

## 测试指南

按照 `.trae/rules/project_rules.md` 铁律 16/17：

1. 先 `cargo llvm-cov` 找未覆盖行
2. 在 `tests/` 下写维度各异的 AAA+精确断言+proptest 不变量测试
3. 每轮 `cargo test/clippy/fmt` 验收
4. 失败先判测试 bug 还是源码 bug 再修
5. 到 ~95% 或 3 轮无增量就换模块

**禁止假修复**（铁律 9/12）
