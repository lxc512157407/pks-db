use super::*;
/// chunk 化阈值：field/member/元素数超过此值的结构分片存储。
///
/// 背景（plan47 W2，实测驱动）：单键整存整取在 1K field 规模尚可（µs 级），
/// 但 HSET/ZADD/LPUSH 是 load-modify-store 整结构——O(对象大小)。bench 实测
/// 100 成员/键时 ZADD 落后 Redis 1.66x，且差距随对象规模放大（1 万元素的
/// hash 每次 HSET 要重写全部 1 万元素）。
///
/// chunk 化：结构按 CHUNK_SIZE 切片存多个 KV，写操作只重写命中的那个 chunk
/// ——O(对象大小) 变 O(CHUNK_SIZE)。读整结构（HGETALL/ZRANGE 全量）时跨
/// chunk 拼接，成本与整存相同（读侧本来就要全量物化）。
///
/// 键布局：`<TAG><user_key>` 存 chunk 0（编码不变，向后兼容）；chunk N>0 存
/// `<TAG><user_key>\x1f<N 的 8 位十进制>`。\x1f（unit separator）不与用户键
/// 冲突（is_reserved_key 只拦首字节 TAG，分片后缀在尾部）。
///
/// 元数据：chunk 0 的编码头部加 chunk_count 前缀（见 chunked_encode），
/// 旧格式（无前缀）识别为单 chunk——存量数据零迁移。
pub(crate) const CHUNK_SIZE: usize = 64;

/// chunk 后缀分隔字节。pub(crate)：commands_ext 的 user_visible_keys 需识别
pub(crate) const CHUNK_SEP: u8 = 0x1f;

/// 分片格式的魔数头（2 字节，BE）。旧单键格式以 u32 count 开头——首字节
/// 是 count 的高位字节，小 count（<16M）时恒为 0x00，与魔数 0xC5C5 不撞。
/// 之所以要显式标记：count 头方案有格式歧义（count=10 的旧格式会被误读
/// 成"10 个分片"），测试实锤（缩容后读回 0 行）。
pub(crate) const CHUNK_MAGIC: [u8; 2] = [0xC5, 0xC5];

/// 分片键：TAG + user_key + 0x1f + 8 位十进制 chunk 序号
pub(crate) fn chunk_key(tag: u8, key: &[u8], chunk: u32) -> Vec<u8> {
    let mut k = internal_key(tag, key);
    k.push(CHUNK_SEP);
    k.extend_from_slice(format!("{chunk:08}").as_bytes());
    k
}

// ============ 混合存储（plan47 W3）：member key 管点操作 ============
//
// 设计（2026-09-22 用户拍板"平收甚至超越"）：Hash/ZSet 的 field/member 级
// 点操作（HGET/HSET/HDEL/HINCRBY/ZSCORE/ZADD/ZREM）直接以引擎 key 承载——
// 复用 bitcask 哈希索引 O(1)，不再逐 chunk 线性解码。枚举（HGETALL/HKEYS/
// HVALS/ZRANGE 全量）继续走 chunk 注册表（见 shard_load）——点操作写 member
// key 的同时维护 chunk 一致性，两者由写路径单一权威保证。
//
// 键布局：`<TAG><user_key><RS>f<field>`（RS = 0x1e record separator）。
// 与 chunk 后缀 0x1f 分离；is_reserved_key 只拦首字节，中段控制字节用户键
// 无法伪造（进入前被 is_reserved_key 拒绝）。ZSet 的 member key 直接存
// 8 字节 f64 bits（BE），H 的 field key 直接存 value 原文。
//
// 计数器：`<TAG><user_key><RS>#` 存 8 字节 BE 元素数（HLEN/ZCARD O(1)）。
// 计数器权威在增量写路径（hset_flat/zadd_flat 系）；chunk 注册表在
// 枚举时懒校准（读全量后 diff 计数，发现漂移回写——防御点查/注册表
// 双源不一致）。

/// member/field key 的记录分隔字节（与 CHUNK_SEP=0x1f 区分）。
/// pub(crate)：commands_ext 的 user_visible_keys 需识别 member key 后缀。
pub(crate) const MEMBER_SEP: u8 = 0x1e;

/// 计数器键后缀（`<TAG><key><RS>#`）
pub(crate) const COUNTER_SUFFIX: u8 = b'#';

/// 计数器最高位兼任**注册表新鲜度位**（对拍回归 29-🟠-10）：摊平值更新只改/// member key（注册表内嵌值滞后）时置位；整写（sync_member_keys 全量重写 +
/// 计数器同步）清位。枚举读据此选路——干净走注册表零点查快路径，脏走合并读。
/// 合并读的 N 次点查税曾让 ZRANGE 全扫对 Redis 从 0.93x 跌到 0.03x（对拍实锤）。
/// 删除路径（计数-1）保位不清——清位只发生在整写收敛点。
///
/// 崩溃顺序契约（2026-09-22 用户拍板"要真修复"，persistent 落盘形态生效；
/// ephemeral 进程亡=全失，无窗口）：
/// ①**先置位后写**——崩溃于 mark 与 insert 之间 = 多脏（合并读，member key
/// 旧值仍在 = 值正确），绝不漏脏（无脏位 + 注册表旧值 = view 读旧值）；
/// ②**注册表先行**——新 member 先 append（条目自带新值）再写 member key：
/// 崩溃残留态"append 已落 / member key 未落"下，枚举可见、点读 miss 走
/// fallback 合并读兜底；后续补写同 member 会再次 append 造成**注册表重复
/// 条目**——由读侧去重收敛（`hash_load*`/`zset_load*` 按 field/member 去重，
/// 首现序 + 末值；成员唯一性是结构语义，去重恒安全），补写后计数器与枚举
/// 一致 = 残留自愈。反向顺序（member key 先行）的残留是"枚举永久不可见
/// 且无自愈路径"（existed=true 永不补 append），故弃。
/// 残留清单：append 与计数 +1 之间崩溃 → ZCARD 暂少计 1，下次同 member
/// 写入对齐；多键原子写（registry+counter+mk 单事务）是引擎层工程，不在本层。
pub(crate) const DIRTY_MARK: u64 = 1 << 63;

// ============ 同键写串行化（29-🟠-11 并发丢写修复）============
//
// registry_append/registry_remove 与计数器读改写是**多 op 序列**，多 worker
// 并发下互相覆盖：两个 ZADD 同键各自读到 n 条注册表 → 各 append → 后写
// 覆盖先写（member 丢）；计数器同理丢 +1（5conn×20 ZADD 同键实测 ZCARD=96
// /枚举仅 87）。按 (tag, user_key) 哈希取 128 桶 parking_lot::Mutex——
// 不同键零争用，同键全串行（点写 O(1)，锁持有 = 几个引擎 op）。
// 崩溃顺序契约（上文）在锁内依然成立：锁保证序列不被并发插队，不改变
// 序列内部顺序。
// 已知边界：命令层"load→改→store"整写序列的**序列级**竞态（两个并发
// 整写同键，load 都在锁外）不在本锁覆盖内——Redis 单线程模型下不存在
// 该形态，多 worker 并发语义归 plan43/56 立项（BATCH-29 登记）。

/// 同键写分片锁桶数（2 的幂，哈希取模）
pub(crate) const REGISTRY_SHARD_COUNT: usize = 128;

/// 同键写分片锁池（parking_lot::Mutex::new 是 const fn，inline const 初始化）
pub(crate) static REGISTRY_SHARDS: [parking_lot::Mutex<()>; REGISTRY_SHARD_COUNT] =
    [const { parking_lot::Mutex::new(()) }; REGISTRY_SHARD_COUNT];

/// 取 (tag, user_key) 对应的分片锁。哈希用 FNV-1a 变体（tag 作初值）。
pub(crate) fn registry_shard(tag: u8, key: &[u8]) -> &'static parking_lot::Mutex<()> {
    let mut h: u64 = 0xcbf29ce484222325 ^ (tag as u64);
    for &b in key {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    &REGISTRY_SHARDS[(h % REGISTRY_SHARD_COUNT as u64) as usize]
}

// ============ 大 ZSet 内存有序树缓存（plan56 P0，P1 分块化） ===========
//
// 动机（W0 实测 @10万成员 BYSCORE LIMIT 10）：chunk 注册表之上的枚举是
// O(N log N) 全量重排（clean 226x / dirty 413x vs Redis skiplist 的
// O(log N + M)）。本缓存给大 zset 补一层**进程内按 (score, member) 有序的
// 分块有序表**（P0 扁平 Vec，P1 分块化——写侧位移从全表 O(N) 降到单块
// O(TREE_CHUNK_TARGET)，读写双轴对 Redis 反超，见 plan56 §7/§10）。
//
// 正确性纪律（BATCH-29 三源教训的正面应用）：
// - **引擎双源（注册表 + member key）永远是权威**，树是可随时重建的加速层：
//   任何一致性疑点（生命周期错配/门槛边界）一律弃树回退 zset_load_view。
// - **一致性锚 = 复用 REGISTRY_SHARDS 同键分片锁**：建树、增量维护、整树
//   替换、失效、以及"持树快照执行查询"全部发生在 registry_shard(TAG_ZSET,
//   key) 临界区内——同键读写串行化，Redis 单键串行同款语义。树在锁内被
//   视为与引擎双源一致（每次锁内写都同步树），读侧无需代数复核。
// - **写侧同步维护是 O(log N) 二分插入/删除**，与 BATCH-29 否决的
//   registry_update_score（O(N) 全扫 chunk）不同类——那是隐性线性税，
//   这与 Redis skiplist 维护价同阶。
// - 持锁查询期间只做内存二分/拷贝（µs 级），不触引擎——不会与引擎操作
//   形成锁序交叉。
//
// 身份键 `(engine 指针, ns 拷贝, user_key 拷贝)`：树内容绑定具体引擎实例
// 与库；ephemeral 每次进程重启从零开始，无跨实例复活面。

/// 触发树物化的成员数门槛（plan56 G1 初值 4096，W0 阈值校准：clean 枚举
/// O(N) 代价恰在 4~5K 成员处穿越 RTT 可见线，门槛下物化不值一次建树价）
pub(crate) const ZSET_TREE_MIN: usize = 4096;

/// 缓存键身份
pub(crate) type TreeIdent = (usize, std::sync::Arc<str>, Vec<u8>);

/// 构造缓存身份键（engine 指针作实例身份）
pub(crate) fn tree_ident(engine: &PksEngine, ns: &str, key: &[u8]) -> TreeIdent {
    (engine as *const _ as usize, std::sync::Arc::from(ns), key.to_vec())
}

/// chunk 目标大小：写侧单次增删的位移上界 ≈ 2×此值元素（~512 对 ≈ 16KB
/// memmove）——对比扁平表 @10万成员 2.4MB 位移缩小 ~150x。读侧块间二分
/// （块数 = N/512）+ 块内二分，查询复杂度不变。
pub(crate) const TREE_CHUNK_TARGET: usize = 512;

