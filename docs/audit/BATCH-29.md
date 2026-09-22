# BATCH-29 审计登记册（plan47 W1-W3：SQL 点查直连索引 + DuckDB 测量偏差修正 + RESP 复合类型混合存储，2026-09-22）

- 基线 commit: 工作区（与 BATCH-15 性能埋点线、BATCH-16~28 语料战役线并行；本册辖
  pks-datafusion/pks_provider、benches/duckdb_micro_bench.rs、
  pks-resp/{structures,commands_ext,lib}、pks-bitcask/engine/{namespace_mgmt,open,mod}）
- 审核者 / 复核者: ZCode（用户拍板"平收甚至超越 Redis"+"一气呵成"→ 编码→回归→性能验证闭环）
- 范围声明: 三条战线：W1 SQL 等值主键点查 O(1) 直连；W2→W3 RESP Hash/ZSet 从 chunk 化
  （O(chunk)）演进到混合存储（member key O(1) + 注册表 + 计数器）；DuckDB bench 逐行
  迭代测量偏差修正。全部结论有 file:line + 实测数据锚点。

## 落地修复

| 编号 | 定级 | file:line | 现象 | 处置 | commit | 回归锚点 |
|------|------|-----------|------|------|--------|-----------|
| 29-🟢-1 | 🟢 | crates/pks-datafusion/src/pks_provider.rs | **SQL 等值主键谓词走 Aeris 线性路径**：`WHERE id=?` 不经 `key_index`（16 分片 O(1)），1M 行 20.6ms 随规模线性，比全列扫慢 6 倍 | 四守卫（单等值谓词/整型主键/无 RLS/非 lazy）直连 `storage.get`→key_index；不满足落回原路径 | 665e253e | 点查返回行=1 核验 + pks-datafusion 490/491（1 失败为同事 arrow_conv WIP） |
| 29-🟢-2 | 🟢 | benches/duckdb_micro_bench.rs（run_duckdb_queries） | **DuckDB 侧逐行 `rows.next()` 计数**：~14ns/行绑定开销使窄投影全扫虚标 14.85ms（假优势 0.08x/11x） | 改 `query_arrow` RecordBatch 列式消费（与 PKS 侧 `ctx.sql()` 对称）；干净窗口复测真值：PKS 1.26ms vs DuckDB 4.63ms = **0.27x 真反超** | 925f3e03 | 干净窗口（rustc=0/free 41GB）1M 行 8 场景全量复跑 |
| 29-🟢-3 | 🟢 | crates/pks-resp/src/structures.rs（混合存储全族） | **RESP Hash/ZSet 单键整存整取 O(N)**：1 万元素 HSET 每次全量重写 5.9s/千次 | 混合存储：member key（`<TAG><key><0x1e>f<field>`，值直存/zset 存 f64 bits）管点操作 O(1)；chunk 注册表管枚举；计数器 key 管 HLEN/ZCARD；整写路径 sync 回填 member key。**@1万 HSET 3.0ms（3913x）/ZADD 1.5ms（7487x），与规模零相关** | 00e60799 | pks-resp 156/156（含 mixed_* 8 用例）+ bigobj_flat_bench |
| 29-🟠-4 | 🟠 | crates/pks-bitcask/src/bitcask/engine/{namespace_mgmt,open,mod}.rs | **点查热路径每 op 双 RwLock 读锁**（namespace_names + namespaces）+ String hash | `ns_lookup_cache: ArcSwap<HashMap<name, Arc<NamespaceRuntime>>>` 无锁读；miss 走权威路径并 rcu 回填；create/rename/open 恢复后 store 快照 | 8d1354d8 | bitcask namespace 66 + get 26 + insert 20 绿；网络面 GET 1.12M ops/s |
| 29-🔴-5 | 🔴 | crates/pks-bitcask/src/bitcask/engine/namespace_mgmt.rs（create/rename_namespace） | **自引入死锁**：refresh_ns_lookup_cache 最初写在 `namespace_names` 写锁作用域内 → 同线程 RwLock 重入 → a20_copy_move 测试卡死（>60s 实锤） | refresh 调用移出写锁作用域（三处 create×2/rename 全改） | 8d1354d8 | a20_copy_move/a20_expiretime 恢复 0.04s 完成；pks-resp 156 全绿 |
| 29-🔴-6 | 🔴 | crates/pks-resp/src/structures.rs（hash_load/zset_load/hset_flat/zincrby_mixed） | **双源值漂移（正确性）**：摊平点写只更新 member key，注册表值滞后——整写路径 load（读注册表旧值）→改→store 会把旧值写回（zincrby 测试实锤：alice 15 被打回 10 → 返回 -10 应 -5） | ①hash_load/zset_load 改合并读（member key 值优先，注册表兜底）——整写 load 入口即拿到新值；②曾试"写侧即时同步注册表"（registry_update_value/score）被 bench 否决：@1万 HSET 2.4→242ms 线性回归，已删；一致性由"合并读 + 整写全量重写"闭环保证 | 00e60799 | mixed_no_value_drift_between_sources 回归测（zincrby 值不回退 + 整写不打回 + HINCRBY 注册表同步）+ 156 全绿 |
| 29-🟡-7 | 🟡 | crates/pks-resp/src/structures.rs | **W2 chunk 增量接口全量死代码**（命令面切混合路径后 hash_set_field 等 7 接口零生产调用——"死代码冒充修复"风险） | 7 接口 + 6 专属测试删除；保留的 fallback（zincrby miss 分支）改走合并读+zadd_mixed | 00e60799 | grep 生产调用=0 核验 + 156 全绿 |
| 29-🟡-8 | 🟡 | crates/pks-resp/src/commands_ext.rs（cmd_hgetall） | **枚举双重合并冗余**：hash_load 已合并读（member key 优先），HGETALL 又逐 field hget_mixed 二次点查——枚举引擎读翻倍，纯浪费 | 删二层循环，直接消费 hash_load 合并结果 | 00e60799 | hgetall 语义测试不受影响（值来源同一事实源） |
| 29-🔴-9 | 🔴 | crates/pks-resp/src/commands_ext.rs（user_visible_keys） | **KEYS/SCAN/DBSIZE 内部键泄漏（回归测试抓到真污染）**：混合存储后 `<TAG><key><0x1e>…`（member key/计数器）与既有 `<TAG><key><0x1f>…`（chunk 尾片）被折叠成 `<key>` ——100 field 的 hash 让 KEYS 里 bigh 重复出现 4 次 | user_visible_keys 增加分隔字节过滤（0x1e/0x1f 双拦）；DBSIZE 分发表本就走 user_visible 口径（cmd_dbsize_filtered），修复单点生效 | 00e60799 | keys_scan_dbsize_exclude_member_keys（bigh 恰 1 次 + DBSIZE=3 + SCAN 同口径）+ 157 全绿 |
| 29-🟠-10 | 🟠 | crates/pks-resp/src/structures.rs（计数器新鲜度位）+ commands_ext.rs（12 处纯读枚举切 view） | **枚举轴对拍回归（Redis 实例在线后相对值对拍抓到）**：`zset_load`/`hash_load` 合并读（29-🔴-6 修值漂移的代价）给枚举加 N 次点查税——ZRANGE 对 Redis 从 0.93x 跌到 **0.03x**（736K→27K ops/s，P99 3.1ms→66ms）、ZRANGEBYSCORE 1.96x→0.06x；点轴盲区当时只跑了 bigobj 点写 bench | 计数器最高位兼任**注册表新鲜度位**：摊平值更新置位，整写清位，删除保位；新增 `hash_load_view`/`zset_load_view`——干净走注册表零点查快路径，脏走合并读（正确性=29-🔴-6 语义不动）；hlen/zcard 掩位；空整写清计数器；**崩溃顺序契约**（用户拍板"要真修复"）：①先置位后写 member key（多脏不漏脏）②新 member 注册表 append 先行（崩溃残留可见+可自愈，读侧去重收敛——计数器门控零成本：条目数==计数跳过去重，实测无条件去重把干净态 ZRANGE 736K 压到 40K） | 00e60799 | mixed_dirty_mark_view_consistency + mixed_crash_ordering_contract + 160 全绿 + 三轮对拍（见下）+ Rust RTT/单场景二分定位 |
| 29-🟠-11 | 🟠 | crates/pks-resp/src/structures.rs（registry_shard 分片锁） | **并发同键点写丢写**（对拍归因期间实锤）：registry_append/registry_remove/计数器读改写是多 op 序列，多 worker 并发同键互相覆盖——5conn×20 ZADD 同键实测 ZCARD=96/枚举仅 87（丢 13%） | 128 桶 `(tag,key)` FNV 哈希分片 parking_lot::Mutex：同键点写路径全串行（hset/hdel/hincrby/hsetnx/zadd/zrem/zincrby 七入口持锁，zincrby 复用无锁内芯 zadd_flat_locked 防重入死锁），不同键零争用 | 00e60799 | mixed_concurrent_zadd_no_lost_writes（8×25 并发 ZADD 精确=200）+ 端到端复测 ZCARD=100/枚举=100 + 160 全绿 |
| 29-🟠-12 | 🟠 | crates/pks-bitcask/src/bitcask/engine/get.rs + crates/pks-resp/src/commands_ext.rs（cmd_mget） | **MGET 三处价差**（对拍 0.60x→0.48x 挂账深挖）：①MGET 无 TTL 惰性检查——**过期键经 MGET 复活可见**（GET 有 expire_if_due_indexed，语义缺口非仅性能）；②get_many→get_unchecked 恒走 read_value_at，miss key 也付 region RwLock + 解析（GET 走 index miss 提前返回零 region 访问）；③pairs→HashMap 中转逐 key 哈希+键克隆 | ①cmd_mget 逐 key expire_if_due_indexed（ttl_any=false 免锁）；②get 判定链抽 get_inner 共享 + get_many 批内走 ns 已解析变体（direct_index 短路 + miss 提前返回）；③新增 get_many_option 保位返回（Vec<Option<Vec>>，重复 key 各自返回=Redis 语义）免 HashMap | acc5d5bc+00e60799 | mget_expired_key_and_duplicate_keys（过期 nil + 重复 key 保位）+ pks-resp 161 全绿 + bitcask get 54 绿 + Rust 单场景二分（MGET fresh/写后/全场景后恒 225-230K 无劣化） |
| 29-🟢-19 | 🟢 | plan56 P1 收尾三件套（structures.rs 树核心 / pax 落盘布局 / engine get.rs+journal reader.rs） | **①分块有序表**：ZsetTree 扁平 Vec→chunks（512/块，块间严格有序+分裂/摘块）——写侧位移 2.4MB→16KB（150x），**ZADD p50 260→29µs（8.3x，对 Redis 4x 反超）**，读轴持平（29µs），读写双轴全面反超；**②PAX 目录分片**：stem 高 8 位→256 子目录（文件数爆炸治理），存量扁平文件失寻自愈（try_load miss→重建重落，零迁移代码）；**③MGET 批量合并读**（29-🟡-13 尾件）：read_many_value_at 分组单锁（ephemeral N 次 writer 锁→每 region 1 次）+ get_many_option 批量路径，请求级 0.48x→0.64x（诚实归因：网络 RTT+客户端帧开销封顶，单 key 2.26M/s 持平——引擎侧收益要 inproc/深批场景显现） | acc5d5bc+00e60799 | pks-resp 169 全绿（树五件套/重启恢复全保）+ bitcask get 54 + commands_ext 103 + 双臂对拍存档 |
| 29-🟡-13 | 🟡 | MGET 请求级 0.48x 终态归因 | **MGET 深度优化挂账 plan56 同族**：修复三处价差后请求级仍 0.48x（臂 B Redis 同客户端 479K vs PKS 231K）；单 key 有效吞吐 2.3M key/s（超 GET）——瓶颈是每请求 10 key 的**逐 key index 查找 + read_value_at 无批量合并**（每 key 独立 region 锁/零拷贝解析）+ 客户端 MGET frame 生成开销两边放大（Redis 臂 B 的 MGET 也只有其 GET 的 1/3）。批量 mmap 合并读（region 内连续 key 单次锁）是正确方向，量级与 ZSet PAX 化同级，归 plan56 立项范围 | 挂账 | 16:24/16:25 两轮四臂复现一致（0.45x/0.48x） |
| 29-🟠-14 | 🟠 | structures.rs 树缓存段 + commands_ext.rs 4 命令分派 | **plan56 P0：大 zset 枚举/范围轴对 Redis 反超**（W0 基线 clean 226x/dirty 413x → clean **胜 3.4x**/dirty **胜 4.4x**，pipe 口径 2.9µs vs Redis 9.9µs）：用户提议的内存有序结构落地为有序表树缓存（≥4096 成员惰性建树，同键分片锁内增量维护，两层 Arc::get_mut 独占快路径原地二分删插/有读者在途 clone 慢路径，引擎双源恒权威、树可随时弃）；ZRANGEBYSCORE/ZCOUNT 二分区间、ZRANGE/ZREVRANGE 有序切片分派；zset_load/zset_load_view 排序器统一 total_cmp（partial_cmp 在有符号零上权威自身乱序——edge 测试实锤）。dirty 形态 18x 合并读税消失（29-🟠-10 的架构代价化解）。**已知代价**：有树时点写含扁平有序表 memmove（65µs→260µs @10万，快路径已消除 872µs 整树 clone），分块有序表归 plan56 P1（→ 已由 29-🟢-19 完成） | 00e60799 | zset_tree_fuzz（400 步×2 轮值级 diff=0）+ edge/lifecycle/concurrent/write_two_paths 五件套 + pks-resp 166 全绿 + bitcask get 54 + commands_ext 103 |
| 29-🔴-15 | 🔴 | structures.rs zset_tree_replace | **树内序不变式破坏（fuzz 抓到的真 bug）**：整写路径 zset_store 传入的 items 是"读改写"中间态——改 score 后未重排，树缓存原样拷贝入树 → 树内序破坏 → 二分 upsert/range 与按位 zip 校验全部错位（@15 位 (15.0,m15) vs (14.45,m3225) 实锤）。任何"load→改→store"命令（ZADD 多对/ZPOPMIN/ZREMRANGE*）都能触发 | replace 入树前 `sort_by(zset_cmp)` 归位（树内序不变式钉死）；同 bug 面：zset_load/zset_load_view 的 partial_cmp 序与树 total_cmp 序不统一也一并修（两序逐位一致是二分前提） | 00e60799 | zset_tree_fuzz_matches_authority 复现即修（失败→修复→绿） |
| 29-🟠-16 | 🟠 | commands_ext.rs expire_delete | **TTL 过期级联缺口（预存，读码新抓）**：惰性过期+主动扫描共用的删除体只删 4 类 TAG 头键，**不清 member key/计数器/chunk 尾片**——带 TTL 的大 hash/zset 过期后同名重建：member key 复活旧分（zadd existed 判定不补注册表 → 枚举缺员）+ 计数器陈旧（ZCARD 虚高） | 改走 `delete_user_key` 全量级联（与 DEL 同构，29-🔴-9 同族防泄漏收口） | 00e60799 | pks-resp 165 全绿（含全部 TTL 用例）+ commands_ext_tests 103 绿 |
| 29-🟠-17 | 🟠 | structures.rs pax 物化段 + zset_range_view 三态分派 | **plan56 L2：pax v5 打通**（树缓存热路径 + pax 列存冷路径闭环，热区+pax 原生模式应用到结构层）：大 zset 在整写收敛/建树时物化 PaxTable（score 有序写入→块间单调→zone map 剪枝）；冷路径（树失 pax 在）从重建树 91.6ms → **剪枝扫 0.16ms（565x）@10万**，与 N 弱相关（跳块 98%）。**过程 bug**：首版分派 pax 兜底是死代码（get_or_build 自动重建树吞掉分支，bench 实锤 pax_cold≈tree_rebuild 同 93ms 才暴露）→ zset_tree_peek 只查不建 + 三态分派修复。教训：分派分支必须有"真的走到"的实测证据 | 00e60799 | pax_zset_cold_path_matches_authority（树失后 6 组区间 pax vs 权威 diff=0）+ pax_zset_lifecycle_and_refresh（快照刷新+DEL 级联）+ pks-resp 168 全绿 + l2_cold_bench 存档 |
| 29-🟠-18 | 🟠 | structures.rs 落盘段 + resp-server.rs 装配 | **plan56 L2.5：pax 落盘 + 重启恢复**：收敛点 flush（tmp+rename 原子写，LZ4）+ 版本键先于数据 bump（崩溃窗口=版本错配弃文件，绝不读陈旧）+ 加载三重校验（版本∧无 dirty∧行数）+ **读时懒落盘**（E2E 实锤的设计空档：持续点写不整写的键永不到收敛点——树 peek 命中且文件过旧时冷查询顺带 flush 一次）。E2E 两代真 server：G1 落盘 → G2 重启 preload 2571→181ms、范围查询 60µs 无 92ms 重建窗口（**重启即快**）。**收尾自纠**：①ephemeral 死重门控（refresh/bump 原无条件挂收敛点，ephemeral 下 pax 永无人读白付 O(N)——按落盘目录门控后 ephemeral 复测 28µs/3.0µs/21µs 持平）；②stem 碰撞 flake 根修（测试间同 ns+key 的 lazy_flush 互删文件；生产单 server 独占目录无此形态，**多引擎共享 PAX_DIR 为不支持形态**已文档化） | 00e60799 | pax_zset_persist_and_reload_across_restart（双引擎模拟重启 diff=0 + 版本错配/dirty 双形态拒载）+ 全量 169 六连绿 + ephemeral 门控复测 + E2E 存档 plan56_l2_pax_cold_path.md |
| 29-🟠-20 | 🟠 | structures.rs（rank_of/rank_slice 分派 + zrem_victims 批删核心 + sync_member_keys_diff）+ commands_ext.rs（7 命令树分派） | **plan56 树分派补齐（zset 命令面全量路径清零）**：①ZRANK/ZREVRANK 走 member key O(1) 取分 + 树 rank_of（块前缀和+块内二分 O(log N)，W0 全量加载排序 ~2ms 级@10万）；②ZREMRANGEBYRANK/BYSCORE、ZPOPMIN/ZPOPMAX 走树/pax 切片圈受害集 → **批量点删**（member key 批删 + 计数一次调 + 注册表 HashSet 单趟批删 + 树一次批量维护——原逐成员删 = K×O(总条目) 注册表扫描 + K 次潜在整树深拷贝；zrem_mixed 多成员路径同享）；③ZRANGE/ZREVRANGE 接 rank_slice 只物化页（收口 P1"留作后续"——原 ZRANGE 0 9 整树拷贝 10 万元素再切 10 个）；④ZMSCORE 批量点读 O(M)。**顺手修三个真 bug**：(a) **缩容整写残留 member key**——sync_member_keys 只插不删，ZPOPMIN/ZREMRANGE* W0 弹掉成员后 ZSCORE 返陈旧分、后续 ZADD 误判 existed 只更新 member key 不进注册表 → 树/权威撕裂；改 sync_member_keys_diff（计数等量免扫零成本，不等 diff 清残留），Hash 同族同修；(b) **负下标 usize 回绕 panic**——`(stop+1).min(len) as usize` 在 stop<-len-1 时回绕 usize::MAX 切片 panic（ZRANGE z -5 -5 len=3 可达），三命令手写归一统一为 normalize_rank_range；(c) **ZPOPMAX count≥2 返回升序**（Redis 应降序）+ **ZREM 删到空 pax 文件泄漏**（塌缩分支缺 pax_zset_drop，改 zset_tree_invalidate 同 DEL 生命周期纪律）。树路径写分派前置：计数器存在且净计数==树 total（迁移态漂移 → W0 整写自愈）；命令层持树快照圈完受害集先 drop 归还独占（否则 Arc::get_mut 恒失败每次深拷贝 O(N)） | 00e60799 | zset_tree_batch_remove_consistency（批删后树/权威/计数三口径 diff=0 + rank_of 全量对拍 + 空键塌缩）+ zset_store_shrink_purges_stale_member_keys + zrem_mixed_batch_semantics_unchanged + normalize_rank_range_bounds + zset_rank_dispatch_regressions（ZPOPMAX 降序/负下标三命令不 panic）+ zmscore_batch_point_reads + pks-resp 176 全绿 + workspace check 门零错误 |

> **29-🟡-13 定级收口（2026-09-22 plan56 W0 实测后）**：plan56 W0 网络臂对拍出数
> ——ZSet 枚举 clean 226x / dirty >4000x（pipe 口径）vs MGET 2x 级（0.48x），
> **不同量级不同优先级**：MGET 批量合并读降为 plan56 可选尾件（W5，顺路不做不
> 立项），原"量级与 ZSet PAX 化同级"判断撤销。详见 plan56 §1.5。
>
> **inproc 臂归因闭环（2026-09-22 深夜补测，29-🟢-19 §10③ 推断钉死成数字）**：
> `BENCH_MODE=embedded BENCH_SCENARIOS=MGET`，embedded MGET 臂双形态开关
> （BENCH_MGET_EMBEDDED=batch/loop，各三连）——**batch 195.7-198.5K req/s
> （≈1.96M key/s）vs loop（10 次逐 key get）180.7-182.5K req/s（≈1.81M
> key/s）：引擎侧批量收益 inproc 形态 +8~9%，为真但小**。归因：inproc 下
> keyspace=10 万均匀取模使 10 key 常跨 region、分组合并率低，且环内
> KeyGen/键构造摊薄收益；"深批场景才显现"的推断**部分证实**（真实收益主
> 要在 network 形态的 RTT/帧摊销面，请求级 0.48x→0.64x）。GET 点查参照
> 1.64M ops/s（p50 0µs）——MGET 批量臂每 key ~0.51µs 仍低于点查 0.61µs，
> 批量路径无劣化。

## 性能账本（全部干净窗口实测）

| 指标 | 修复前 | 修复后 | 出处 |
|------|--------|--------|------|
| SQL 点查 @1M 行 | 20.6ms | 0.15ms（137x） | duckdb_micro_bench + key_index |
| 窄投影全扫 @1M（对 DuckDB） | 假优势 0.08x（测量偏差） | **0.27x 真反超** | query_arrow 修正后复测 |
| HSET 更新 @1万元素 ×1000 | 5931ms | **3.0ms（3913x）** | bigobj_flat_bench |
| ZADD 更新 @1万元素 ×1000 | 5733ms | **1.5ms（7487x）** | bigobj_flat_bench |
| RESP GET（网络面 50conn×16pipe） | 0.80x Redis | 1.12M ops/s 绝对值（Redis 对拍待实例在线） | resp_compare_bench |
| TPC-H 值级 diff（W1 后） | — | **22✓/0✗** | tpch_diff_w1.log |

## 对拍相对值（2026-09-22 Redis 8.10.2 实例在线后补账，四臂口径同 canonical）

**三轮演进**（报告：redis_compare_20260922_{1332,1450,1559}.md，全程同口径）：

| 轮次 | 点轴（GET/HGET/SET/PING） | 枚举轴（ZRANGE/ZRANGEBYSCORE） | 状态 |
|:--|:--|:--|:--|
| ①13:32（修复 29-🟠-10 前） | GET 1.17x / HGET 1.23x / SET 1.33x / PING 1.36x **点轴反超** | 0.03x / 0.06x（合并读税实锤） | 回归发现 |
| ②14:50（新鲜度位后） | SET 1.37x / GET 1.14x / HGET 1.19x（点轴保持健康） | 0.04x / 0.06x（未恢复） | 深挖 |
| ③15:59（+并发丢写修复后） | SET 1.21x / GET 1.18x / HGET 1.20x / PING 1.31x | 0.06x / 0.10x（终态，见归因） | 终态 |
| ④16:25（+MGET 修复后） | GET 1.09x / HGET 1.18x（点轴保持） | 0.01x / 0.02x（两轮复现 0.01x——ZADD 混跑脏键归因下限，见 29-🟠-10） | 终态 |
| MGET 线 | 0.60x（①）→ 0.48x 终态：三处价差修复（29-🟠-12）+ 深度优化挂账（29-🟡-13，逐 key 无批量合并） | — | 挂账 plan56 |

**枚举轴终态归因（Rust 客户端单场景二分钉死）**：全新 server、ZRANGE 首场景、
干净 preload 下 **970K ops/s（超 canonical 736K）**——快路径本身健康。bench 混跑
塌方机制：ZADD 场景 50 连接 seq 各自从 0 → `m{seq}` member 跨连接重名 → 全部是
既有 member 的 score 更新 → 键恒脏 → ZRANGE 继承脏键走合并读（100+ 点查/请求，
RTT 实测 +1150µs @200 成员）。**这不是 bug 是架构代价**：Redis score 更新
O(log n) 无脏概念；PKS 混合存储"score 更新 O(1) + 枚举脏时付合并价"——
canonical 的 736K 本身带着 29-🔴-6 值漂移 bug（当时无合并读）。真实负载
（写后读各键独立/更新混合）快路径可期；"持续热更新+高频枚举同键"负载形态
是 plan56 PAX 化的正主靶点（score 有序物化后无脏概念）。

**负结果注记**：Python 多线程探针（50conn 复现）是 GIL 瓶颈假信号（zrange 与
lrange 同塌 27K），Rust 单场景二分才定位真相——**测服务端必须用同款 Rust 客户端**
（用户拍板）。bench 加 `BENCH_SCENARIOS` 场景过滤（诊断基建）。

过程纪要：`.cargo/config.toml` target-dir 重定向（D:/pks-cache）曾使编排器
"编译成功但产物缺失"，已改 `cargo metadata` 解析真实 target 目录；bench/编排器
头注过时的"整对象 blob"架构描述同步修正为混合存储现状。

## 负结果与封存

- **registry_update_value/score（写侧即时同步注册表）**：正确性方案上正确，性能上否决
  （每 op 全扫 chunk → @1万 HSET 线性回归 242ms）。教训：双源一致性优先在**读侧合并**，
  写侧即时同步是隐性 O(N) 税。已删，靠 hash_load/zset_load 合并读闭环。
- **ZRANGEBYSCORE 大 zset 超越轴**：PAX 化（阈值触发升级 PaxBackend 热冷管线）是 plan 级
  工程，本批不动（用户已认可分期）；当前 O(N log N) 为 chunk 存储天花板。
  **→ 已立项 [plan56](../plans/plan56-resp-big-zset-pax.md)（2026-09-22），W0 基线/
  阈值校准 → W4 验收门四段。**
- **合并读作为枚举常态路径（29-🟠-10 第一轮对拍实锤）**：修值漂移的合并读若无条件
  走，枚举轴付 N 倍点查税（ZRANGE 0.93x→0.03x）。教训：**双源一致性的读侧合并要配
  新鲜度短路**——干净态零税，脏态才付合并价。与上一条同根：写侧同步是 O(N) 税，
  读侧无条件合并也是 O(N) 税，两税都归收敛点（整写/脏态）付。
