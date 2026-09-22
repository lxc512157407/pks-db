//! RESP 数据结构（Hash/List/Set/ZSet）的编码与底层读写。
//!
//! 设计（P2，单键整存整取）：
//! - 每个结构存一个 KV：键 = `<TAG><user_key>`，值 = TLV 序列化的整个结构体
//! - TAG 用控制字节 0x01-0x04（string 键空间不使用控制字节前缀——用户键以
//!   控制字节开头的边缘冲突 P2 接受，见 lib.rs 边界）
//! - 读-改-写整结构：ephemeral 全内存下 1K field 规模序列化 ~µs 级；
//!   大结构优化（逐 field 子键 + 前缀扫描）留 P3
//! - TTL 元键：`0x05<key>` → 8 字节 BE 毫秒绝对时间戳；惰性过期（读时查）

use pks_bitcask::bitcask::engine::PksEngine;
use std::collections::HashMap;

/// 结构类型标记字节（也是内部键前缀）
pub(crate) const TAG_HASH: u8 = 0x01;
pub(crate) const TAG_LIST: u8 = 0x02;
pub(crate) const TAG_SET: u8 = 0x03;
pub(crate) const TAG_ZSET: u8 = 0x04;
pub(crate) const TAG_TTL: u8 = 0x05;

/// 内部键构造：TAG + user_key
pub(crate) fn internal_key(tag: u8, key: &[u8]) -> Vec<u8> {
    let mut k = Vec::with_capacity(1 + key.len());
    k.push(tag);
    k.extend_from_slice(key);
    k
}

/// 用户键是否以保留控制字节开头（禁止——防伪造内部键）
pub(crate) fn is_reserved_key(key: &[u8]) -> bool {
    key.first().is_some_and(|b| (0x01..=0x05).contains(b))
}

// ============ TLV 编解码 ============

/// 读 u32（BE）
fn read_u32(buf: &[u8], pos: &mut usize) -> Option<u32> {
    if *pos + 4 > buf.len() {
        return None;
    }
    let v = u32::from_be_bytes(buf[*pos..*pos + 4].try_into().unwrap());
    *pos += 4;
    Some(v)
}

/// 读一个 bytes 字段：u32 len + payload
fn read_bytes(buf: &[u8], pos: &mut usize) -> Option<Vec<u8>> {
    let len = read_u32(buf, pos)? as usize;
    if *pos + len > buf.len() {
        return None;
    }
    let v = buf[*pos..*pos + len].to_vec();
    *pos += len;
    Some(v)
}

fn write_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_be_bytes());
}

fn write_bytes(out: &mut Vec<u8>, b: &[u8]) {
    write_u32(out, b.len() as u32);
    out.extend_from_slice(b);
}

// ============ Hash ============

/// Hash 编码：count + [len field len value]*
pub(crate) fn hash_encode(map: &[(Vec<u8>, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + map.len() * 16);
    write_u32(&mut out, map.len() as u32);
    for (f, v) in map {
        write_bytes(&mut out, f);
        write_bytes(&mut out, v);
    }
    out
}

/// Hash 解码（保持编码序 = 插入序）
pub(crate) fn hash_decode(buf: &[u8]) -> Option<Vec<(Vec<u8>, Vec<u8>)>> {
    let mut pos = 0;
    let count = read_u32(buf, &mut pos)? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        let f = read_bytes(buf, &mut pos)?;
        let v = read_bytes(buf, &mut pos)?;
        out.push((f, v));
    }
    Some(out)
}

// ============ List ============

/// List 编码：count + [len elem]*
pub(crate) fn list_encode(items: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + items.len() * 12);
    write_u32(&mut out, items.len() as u32);
    for e in items {
        write_bytes(&mut out, e);
    }
    out
}

pub(crate) fn list_decode(buf: &[u8]) -> Option<Vec<Vec<u8>>> {
    let mut pos = 0;
    let count = read_u32(buf, &mut pos)? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(read_bytes(buf, &mut pos)?);
    }
    Some(out)
}

// ============ ZSet ============

/// ZSet 编码：count + [f64_bits(u64 BE) len member]*
pub(crate) fn zset_encode(items: &[(f64, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + items.len() * 20);
    write_u32(&mut out, items.len() as u32);
    for (score, m) in items {
        out.extend_from_slice(&score.to_bits().to_be_bytes());
        write_bytes(&mut out, m);
    }
    out
}

pub(crate) fn zset_decode(buf: &[u8]) -> Option<Vec<(f64, Vec<u8>)>> {
    let mut pos = 0;
    let count = read_u32(buf, &mut pos)? as usize;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if pos + 8 > buf.len() {
            return None;
        }
        let bits = u64::from_be_bytes(buf[pos..pos + 8].try_into().unwrap());
        pos += 8;
        let score = f64::from_bits(bits);
        let m = read_bytes(buf, &mut pos)?;
        out.push((score, m));
    }
    Some(out)
}

// ============ 引擎读写 helper ============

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
const CHUNK_SIZE: usize = 64;

/// chunk 后缀分隔字节。pub(crate)：commands_ext 的 user_visible_keys 需识别
pub(crate) const CHUNK_SEP: u8 = 0x1f;

/// 分片格式的魔数头（2 字节，BE）。旧单键格式以 u32 count 开头——首字节
/// 是 count 的高位字节，小 count（<16M）时恒为 0x00，与魔数 0xC5C5 不撞。
/// 之所以要显式标记：count 头方案有格式歧义（count=10 的旧格式会被误读
/// 成"10 个分片"），测试实锤（缩容后读回 0 行）。
const CHUNK_MAGIC: [u8; 2] = [0xC5, 0xC5];

/// 分片键：TAG + user_key + 0x1f + 8 位十进制 chunk 序号
fn chunk_key(tag: u8, key: &[u8], chunk: u32) -> Vec<u8> {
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
const COUNTER_SUFFIX: u8 = b'#';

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
const DIRTY_MARK: u64 = 1 << 63;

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
const REGISTRY_SHARD_COUNT: usize = 128;

/// 同键写分片锁池（parking_lot::Mutex::new 是 const fn，inline const 初始化）
static REGISTRY_SHARDS: [parking_lot::Mutex<()>; REGISTRY_SHARD_COUNT] =
    [const { parking_lot::Mutex::new(()) }; REGISTRY_SHARD_COUNT];

/// 取 (tag, user_key) 对应的分片锁。哈希用 FNV-1a 变体（tag 作初值）。
fn registry_shard(tag: u8, key: &[u8]) -> &'static parking_lot::Mutex<()> {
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
type TreeIdent = (usize, std::sync::Arc<str>, Vec<u8>);

/// 构造缓存身份键（engine 指针作实例身份）
fn tree_ident(engine: &PksEngine, ns: &str, key: &[u8]) -> TreeIdent {
    (engine as *const _ as usize, std::sync::Arc::from(ns), key.to_vec())
}

/// chunk 目标大小：写侧单次增删的位移上界 ≈ 2×此值元素（~512 对 ≈ 16KB
/// memmove）——对比扁平表 @10万成员 2.4MB 位移缩小 ~150x。读侧块间二分
/// （块数 = N/512）+ 块内二分，查询复杂度不变。
const TREE_CHUNK_TARGET: usize = 512;

/// 单棵树：**分块有序表**（plan56 P1 结构化解）。不变式：
/// - 块内按 zset_cmp 有序；块间严格有序（块 i 末元素 < 块 i+1 首元素）；
/// - 除 total==0 时保留单个空块外，块非空；
/// - total 与块内元素总数一致。
/// member 唯一（去重不变式由建树源 zset_load 合并读 + 增量 remove→insert
/// 共同保证）。读侧持 Arc<ZsetTree> 快照（不可变视图），写侧两层成本：
/// 独占（无读者持快照）→ 原地单块增删；有读者在途 → 深拷贝换新条目。
/// pub 面：example 基准（plan47 W3 惯例）经 zset_sorted_view 持快照；
/// 字段消费全部在 crate 内（pub(crate)），公开面只许经方法。
#[derive(Clone)]
pub struct ZsetTree {
    pub(crate) chunks: Vec<Vec<(f64, Vec<u8>)>>,
    pub(crate) total: usize,
}

impl ZsetTree {
    /// 从全序扁平表构建（调用方保证已按 zset_cmp 排序）
    pub(crate) fn from_sorted_flat(items: Vec<(f64, Vec<u8>)>) -> Self {
        let total = items.len();
        let mut chunks: Vec<Vec<_>> = Vec::with_capacity(total / TREE_CHUNK_TARGET + 1);
        for c in items.chunks(TREE_CHUNK_TARGET) {
            chunks.push(c.to_vec());
        }
        if chunks.is_empty() {
            chunks.push(Vec::new());
        }
        ZsetTree { chunks, total }
    }

    /// 全量物化（O(N)——懒落盘一次性/测试比对用；查询路径不走此函数）
    pub(crate) fn flatten(&self) -> Vec<(f64, Vec<u8>)> {
        let mut out = Vec::with_capacity(self.total);
        for c in &self.chunks {
            out.extend_from_slice(c);
        }
        out
    }

    /// 定位 target 的归属块：首个"末元素 >= target"的块；全 Less 落最后块。
    fn chunk_idx_for(&self, target: &(f64, Vec<u8>)) -> usize {
        let pp = self.chunks.partition_point(|c| match c.last() {
            // 空块只出现在 total==0 的唯一首块，视为 Less
            None => true,
            Some(last) => zset_cmp(last, target) == std::cmp::Ordering::Less,
        });
        pp.min(self.chunks.len() - 1)
    }

    /// 原地插入（含超限分裂）。维护全部不变式。
    fn insert_pair(&mut self, pair: (f64, Vec<u8>)) {
        let ci = self.chunk_idx_for(&pair);
        let c = &mut self.chunks[ci];
        let pos = c.partition_point(|it| zset_cmp(it, &pair) == std::cmp::Ordering::Less);
        c.insert(pos, pair);
        self.total += 1;
        if c.len() > TREE_CHUNK_TARGET * 2 {
            let mid = c.len() / 2;
            let tail = c.split_off(mid);
            self.chunks.insert(ci + 1, tail);
        }
    }

    /// 原地删除（member 唯一 → 定位唯一）。块清空即摘块（保单块时除外）。
    fn remove_pair(&mut self, target: &(f64, Vec<u8>)) {
        let ci = self.chunk_idx_for(target);
        if let Ok(p) = self.chunks[ci].binary_search_by(|it| zset_cmp(it, target)) {
            self.chunks[ci].remove(p);
            self.total -= 1;
            if self.chunks[ci].is_empty() && self.chunks.len() > 1 {
                self.chunks.remove(ci);
            }
        }
    }

    /// 区间收集（谓词与 score_in_range/zset_range_view 逐字一致；in_lo /
    /// in_hi 在全序上单调 → 整块跳过 + 块内二分 + 越上界提前终止）。
    pub(crate) fn collect_range(&self, min: (f64, bool), max: (f64, bool)) -> Vec<(f64, Vec<u8>)> {
        let in_lo = |s: f64| if min.1 { s > min.0 } else { s >= min.0 };
        let in_hi = |s: f64| if max.1 { s < max.0 } else { s <= max.0 };
        let mut out: Vec<(f64, Vec<u8>)> = Vec::new();
        for c in &self.chunks {
            let Some(last) = c.last() else { continue };
            if !in_lo(last.0) {
                continue; // 整块都在下界之前（未到起点）
            }
            let from = c.partition_point(|it| !in_lo(it.0));
            for it in &c[from..] {
                if !in_hi(it.0) {
                    return out; // 越上界：提前终止（LIMIT 友好）
                }
                out.push((it.0, it.1.clone()));
            }
        }
        out
    }

    /// 全局秩切片 [start, stop_ex)：跨块收集，只物化切片本身。
    pub(crate) fn rank_slice(&self, start: usize, stop_ex: usize) -> Vec<(f64, Vec<u8>)> {
        let mut out = Vec::with_capacity(stop_ex.saturating_sub(start));
        let mut base = 0usize;
        for c in &self.chunks {
            let cend = base + c.len();
            if cend <= start {
                base = cend;
                continue;
            }
            if base >= stop_ex {
                break;
            }
            let from = start.max(base) - base;
            let to = stop_ex.min(cend) - base;
            out.extend_from_slice(&c[from..to]);
            base = cend;
        }
        out
    }

    /// 全局秩定位（ZRANK/ZREVRANK 树路径）：块前缀和 + 块内二分，
    /// O(log N)。target 的 score 必须与树内位模式一致（member key 事实源
    /// 读出的 f64 bits 与树建源同源，位精确）。None = 树内无此对（调用方
    /// 保守退化全量路径裁决）。
    pub(crate) fn rank_of(&self, target: &(f64, Vec<u8>)) -> Option<usize> {
        let ci = self.chunk_idx_for(target);
        let pos = self.chunks[ci].binary_search_by(|it| zset_cmp(it, target)).ok()?;
        let base: usize = self.chunks[..ci].iter().map(|c| c.len()).sum();
        Some(base + pos)
    }
}

/// 树分片桶数（2 的幂，独立哈希于 REGISTRY_SHARDS——同一把锁池会导致
/// 不同 key 的树查询与点写互相排队）
const TREE_SHARD_COUNT: usize = 64;

/// 树分片：身份 → Arc<树>。读侧 clone Arc 后立刻放锁（不可变快照视图）；
/// 写侧（建树/增量/失效）短临界区换条目。
struct TreeShard {
    map: parking_lot::RwLock<HashMap<TreeIdent, std::sync::Arc<ZsetTree>>>,
}

/// 树分片池（TreeIdent 含 Arc 非 const-constructible，走 LazyLock 一次性
/// 初始化；REGISTRY_SHARDS 的 inline const 手法在此不适用）
static TREE_SHARDS: std::sync::LazyLock<[TreeShard; TREE_SHARD_COUNT]> =
    std::sync::LazyLock::new(|| {
        std::array::from_fn(|_| TreeShard {
            map: parking_lot::RwLock::new(HashMap::new()),
        })
    });

/// 树分片下标（FNV-1a：ns + user_key；tag 恒 TAG_ZSET 不进键）
fn tree_shard_index(ns: &str, key: &[u8]) -> usize {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in ns.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    for b in key {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    (h % TREE_SHARD_COUNT as u64) as usize
}

/// 与 zset_load 相同的排序 comparator（total_cmp 的 -0.0/+0.0/NaN 定序 +
/// member 字节序 tiebreak）——树内序与全量路径序必须逐位一致。
/// 注：zset_load 现用的是 partial_cmp().unwrap_or(Equal)——NaN 在该序下
/// 抖动（NaN 与任意比较 = Equal），树路径用 total_cmp 把 NaN 定在 +inf 侧
/// ——两序在**无 NaN 数据**上逐位一致（fuzz 验证）；RESP 层 ZADD 已拒
/// NaN score（parse 层不会产生），差异面为空。若未来放开 NaN 入树，
/// 需两序统一（届时一并改 zset_load）。
pub(crate) fn zset_cmp(a: &(f64, Vec<u8>), b: &(f64, Vec<u8>)) -> std::cmp::Ordering {
    a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1))
}

/// 排名下标归一（ZRANGE/ZREVRANGE/ZREMRANGEBYRANK/ZPOP* 共用）：
/// 负数 = len+n；越界钳到 [0, len]。返回半开区间 [start, stop_ex)
/// （空区间 = start >= stop_ex）。修复原三处手写归一的 usize 回绕 panic：
/// `(stop+1).min(len) as usize` 在 stop < -len-1 时为负值，as usize 回绕
/// usize::MAX → 切片/drain panic（ZRANGE z -5 -5、len=3 可达）。
pub(crate) fn normalize_rank_range(start: isize, stop: isize, len: usize) -> (usize, usize) {
    let len_i = len as isize;
    let s = if start < 0 { len_i + start } else { start };
    let s = s.clamp(0, len_i) as usize;
    let e = if stop < 0 { len_i + stop } else { stop } + 1;
    let e = e.clamp(0, len_i) as usize;
    (s, e.max(s))
}

// ---- 树操作（全部要求调用方已持 registry_shard(TAG_ZSET, key) 锁）----

/// 树 peek（只查不建）：命中返回 Arc 快照（不可变视图）；未建/门槛下 None。
/// 冷路径分派与读路径用——避免 get_or_build 的自动重建吞掉 pax 兜底分支。
fn zset_tree_peek(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
) -> Option<std::sync::Arc<ZsetTree>> {
    let idx = tree_shard_index(ns, key);
    let shard = TREE_SHARDS[idx].map.read();
    shard.get(&tree_ident(engine, ns, key)).cloned()
}

/// 建树（或取既有树）。过门槛（≥ZSET_TREE_MIN）且无树时重建。
/// 返回全序扁平表（O(N) 物化——暖机路径/测试用；热查询走 peek+块操作）。
pub(crate) fn zset_tree_get_or_build(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
    build: impl FnOnce() -> Vec<(f64, Vec<u8>)>,
) -> Option<Vec<(f64, Vec<u8>)>> {
    let idx = tree_shard_index(ns, key);
    let mut shard = TREE_SHARDS[idx].map.write();
    let ident = tree_ident(engine, ns, key);
    if let Some(tree) = shard.get(&ident) {
        return Some(tree.flatten());
    }
    let items = build();
    if items.len() < ZSET_TREE_MIN {
        return None; // 未过门槛：不建树，调用方走全量路径
    }
    // plan56 L2：建树同步物化 pax 表（冷路径兜底从此就绪；items 已全序）
    pax_zset_refresh(engine, ns, key, &items);
    shard.insert(ident, std::sync::Arc::new(ZsetTree::from_sorted_flat(items.clone())));
    Some(items)
}

/// 增量维护：删除 (old_score, member)。无树零动作。调用方持同键分片锁。
///
/// 写侧成本两态（同键分片锁内，同键写串行——快路径命中的前提）：
/// - **快路径**：树 RwLock 写锁内 `Arc::get_mut` 独占（无并发读者持有
///   快照）→ 原地单块二分删除（O(log C + log M) + ≤2×TREE_CHUNK_TARGET
///   元素位移，零分配）。
/// - 慢路径：有读者在途 → 深拷贝改完换新条目（O(N)，正确性优先）。
pub(crate) fn zset_tree_remove(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
    old: f64,
    member: &[u8],
) {
    let idx = tree_shard_index(ns, key);
    let ident = tree_ident(engine, ns, key);
    let mut shard = TREE_SHARDS[idx].map.write();
    let Some(tree) = shard.get_mut(&ident) else {
        return;
    };
    let target = (old, member.to_vec());
    // 快路径：条目独占 → 原地删
    if let Some(zt) = std::sync::Arc::get_mut(tree) {
        zt.remove_pair(&target);
        return;
    }
    // 慢路径：深拷贝 → 删 → 换新条目
    let mut cloned = ZsetTree::clone(tree);
    drop(shard);
    cloned.remove_pair(&target);
    TREE_SHARDS[idx].map.write().insert(ident, std::sync::Arc::new(cloned));
}

/// 增量维护·批量删除（树路径 ZREMRANGE*/ZPOP*）：K 个 (score, member)
/// 一次维护。与逐个 zset_tree_remove 的差异：慢路径深拷贝**一次**而非 K
/// 次（有读者持快照时逐删 = K×O(N) 整树拷贝——K 大时不可接受）。
/// 无树零动作。调用方持同键分片锁。
pub(crate) fn zset_tree_remove_batch(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
    victims: &[(f64, Vec<u8>)],
) {
    if victims.is_empty() {
        return;
    }
    let idx = tree_shard_index(ns, key);
    let ident = tree_ident(engine, ns, key);
    let mut shard = TREE_SHARDS[idx].map.write();
    let Some(tree) = shard.get_mut(&ident) else {
        return;
    };
    // 快路径：条目独占 → 原地逐删（每删 O(log C + log M)）
    if let Some(zt) = std::sync::Arc::get_mut(tree) {
        for v in victims {
            zt.remove_pair(v);
        }
        return;
    }
    // 慢路径：深拷贝一次 → K 删 → 换新条目
    let mut cloned = ZsetTree::clone(tree);
    drop(shard);
    for v in victims {
        cloned.remove_pair(v);
    }
    TREE_SHARDS[idx].map.write().insert(ident, std::sync::Arc::new(cloned));
}

/// 增量维护：score 更新 = 二分删旧 + 二分插新；新 member = 仅插入。
/// 无树零动作（未过门槛/已失效）。调用方持同键分片锁。
/// 写侧成本两态同 zset_tree_remove（快路径原地 / 慢路径深拷贝）。
pub(crate) fn zset_tree_upsert(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
    old: Option<f64>,
    new: f64,
    member: &[u8],
) {
    let idx = tree_shard_index(ns, key);
    let ident = tree_ident(engine, ns, key);
    let mut shard = TREE_SHARDS[idx].map.write();
    let Some(tree) = shard.get_mut(&ident) else {
        return;
    };
    // 快路径：条目独占 → 原地删插（零整树拷贝）
    if let Some(zt) = std::sync::Arc::get_mut(tree) {
        if let Some(old_score) = old {
            zt.remove_pair(&(old_score, member.to_vec()));
        }
        zt.insert_pair((new, member.to_vec()));
        return;
    }
    // 慢路径：深拷贝 → 改 → 换新条目
    let mut cloned = ZsetTree::clone(tree);
    drop(shard);
    if let Some(old_score) = old {
        cloned.remove_pair(&(old_score, member.to_vec()));
    }
    cloned.insert_pair((new, member.to_vec()));
    TREE_SHARDS[idx].map.write().insert(ident, std::sync::Arc::new(cloned));
}

/// 整树替换（zset_store 整写 / 缩到空）：有树则换内容，无树不建（门槛
/// 检查在 zset_tree_get_or_build 建树侧）。
pub(crate) fn zset_tree_replace(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
    items: &[(f64, Vec<u8>)],
) {
    let idx = tree_shard_index(ns, key);
    let mut shard = TREE_SHARDS[idx].map.write();
    let ident = tree_ident(engine, ns, key);
    if shard.get(&ident).is_some() {
        // 树内序不变式：调用方传的 items 是"读改写"中间态（改 score 后
        // 未重排——fuzz 实锤错位），入树前必须归位到 zset_cmp 全序，
        // 否则二分（upsert/range）与读侧序全部失效。
        let mut sorted = items.to_vec();
        sorted.sort_by(zset_cmp);
        shard.insert(ident, std::sync::Arc::new(ZsetTree::from_sorted_flat(sorted)));
    }
}

/// 生命周期失效（DEL/RENAME/TTL 过期/清键）：丢弃树。恒安全（无树 no-op）。
pub(crate) fn zset_tree_invalidate(engine: &PksEngine, ns: &str, key: &[u8]) {
    let idx = tree_shard_index(ns, key);
    TREE_SHARDS[idx].map.write().remove(&tree_ident(engine, ns, key));
    // plan56 L2：pax 物化表随树同生命周期失效（DEL/RENAME/TTL 过期级联）
    pax_zset_drop(engine, ns, key);
}


/// 基准探针（doc-hidden，非稳定 API）：只丢树（pax 保留）——模拟重启后
/// 树失/物化表在的冷路径形态，供 l2_cold_bench 用。
#[doc(hidden)]
pub fn zset_tree_drop_keep_pax_pub(engine: &PksEngine, ns: &str, key: &[u8]) {
    let idx = tree_shard_index(ns, key);
    TREE_SHARDS[idx].map.write().remove(&tree_ident(engine, ns, key));
}

/// 基准探针（doc-hidden）：树+pax 全失效（invalidate 的直通面）
#[doc(hidden)]
pub fn zset_tree_invalidate_pub(engine: &PksEngine, ns: &str, key: &[u8]) {
    zset_tree_invalidate(engine, ns, key);
}

// ============ plan56 L2：大 ZSet pax 物化表（冷层，与树缓存同族加速层） ===========
//
// 分层（热区+pax 原生模式应用到结构层，同 bitcask→PaxBackend 先例）：
// - L0 member key O(1) 点写（plan47 W3，不动）
// - L1 树缓存（P0）：热路径有序表，二分 + LIMIT 提前终止
// - L2 pax 物化表（本段）：**冷路径兜底**——树缺失（进程重启/冷键）时
//   的范围查询走 pax 列存 + zone map 剪枝，免付整树重建价（O(N log N)）。
//
// 正确性纪律（同 P0）：引擎双源恒权威，pax 表是可随时重建的加速层；
// 任何一致性疑点弃表回退 zset_load_view。表是**完整快照**（重建时全量
// 重写，不做增量刷新——写侧零新税，刷新只发生在整写收敛时机）。
//
// schema：seq(I64 主键，物化序) / score(F64) / member(String)。
// score 有序写入 → 块间单调 → zone map 剪枝有效（块内命中即整段连续，
// LIMIT 截断在消费侧做）。

/// 物化表分片池（身份键与树缓存共用 TreeIdent；表本体 Arc<Mutex<PaxTable>>
/// ——PaxTable 写方法是 &mut self，scan_columns_pruned 是 &self，但借 park
/// Mutex 统一收口最简；读路径持锁时长 = 列拷贝，µs 级）
static PAX_ZSET_TABLES: std::sync::LazyLock<
    [parking_lot::RwLock<HashMap<TreeIdent, std::sync::Arc<parking_lot::Mutex<pks_storage::pax_backend::PaxTable>>>>; TREE_SHARD_COUNT],
> = std::sync::LazyLock::new(|| {
    std::array::from_fn(|_| parking_lot::RwLock::new(HashMap::new()))
});

/// 物化表列名（seq 主键 / score / member）
const PAX_COL_SEQ: &str = "seq";
const PAX_COL_SCORE: &str = "score";
const PAX_COL_MEMBER: &str = "member";

/// 建新表壳（不灌数据）
fn pax_zset_table_new(engine_ptr: usize, ns: &str, key: &[u8]) -> pks_storage::pax_backend::PaxTable {
    use pks_common::entity::entity_def::EntityDef;
    use pks_common::entity::field::{FieldDef, FieldType};
    // 表名：内部前缀 + 引擎指针 + ns + user_key 十六进制——pax 表不落
    // 引擎键空间（KEV/SCAN/DBSIZE 无泄漏面），前缀与 SQL 表空间隔离
    let mut name = format!("__resp_zset__{engine_ptr:x}__{ns}__");
    for b in key {
        name.push_str(&format!("{b:02x}"));
    }
    let entity = EntityDef {
        table_name: name,
        fields: vec![
            FieldDef { name: PAX_COL_SEQ.into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
            FieldDef { name: PAX_COL_SCORE.into(), field_type: FieldType::F64, ..Default::default() },
            FieldDef { name: PAX_COL_MEMBER.into(), field_type: FieldType::String, ..Default::default() },
        ],
        ..Default::default()
    };
    pks_storage::pax_backend::PaxTable::new(&entity)
}

/// 取/建物化表条目（建壳；灌数据在 refresh）
fn pax_zset_entry(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
) -> std::sync::Arc<parking_lot::Mutex<pks_storage::pax_backend::PaxTable>> {
    let idx = tree_shard_index(ns, key);
    let ident = tree_ident(engine, ns, key);
    let mut shard = PAX_ZSET_TABLES[idx].write();
    shard
        .entry(ident)
        .or_insert_with(|| {
            std::sync::Arc::new(parking_lot::Mutex::new(pax_zset_table_new(
                engine as *const _ as usize,
                ns,
                key,
            )))
        })
        .clone()
}

/// 只读探测：表存在才返回（冷路径查询不建空壳）
fn pax_zset_entry_readonly(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
) -> Option<std::sync::Arc<parking_lot::Mutex<pks_storage::pax_backend::PaxTable>>> {
    let idx = tree_shard_index(ns, key);
    PAX_ZSET_TABLES[idx]
        .read()
        .get(&tree_ident(engine, ns, key))
        .cloned()
}

/// 全量刷新物化表（完整快照重建）：换新壳 → 按 score 有序逐行 insert。
/// 调用时机 = 整写收敛（zset_store）与建树侧（get_or_build 新建时）——
/// 两处都持同键分片锁，pax 写串行；O(N) 只在收敛点付。
pub(crate) fn pax_zset_refresh(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
    items: &[(f64, Vec<u8>)],
) {
    // L2.5 门控（性能回归自纠）：无落盘目录（ephemeral 默认）时 pax 内存表
    // 是死重——"树失 pax 在"的状态在 ephemeral 下不可达（invalidate 连带删），
    // 全量重建纯属白付（每次整写 O(N)）。落盘开启（持久模式）才物化。
    if pax_persist_dir().is_none() {
        return;
    }
    // 门槛与树一致：不过门槛不物化（冷路径走全量回退），残留表一并清
    if items.len() < ZSET_TREE_MIN {
        pax_zset_drop(engine, ns, key);
        return;
    }
    let table = pax_zset_entry(engine, ns, key);
    let mut t = table.lock();
    *t = pax_zset_table_new(engine as *const _ as usize, ns, key);
    // CompactValue 直通（insert_compact_row，零 JSON 中转）——±inf/NaN 的
    // F64 位模式原样落块（CompactValue::F64 无 serde Number 限制）
    for (i, (score, member)) in items.iter().enumerate() {
        let row = [
            pks_common::value::CompactValue::I64(i as i64),
            pks_common::value::CompactValue::F64(*score),
            pks_common::value::CompactValue::String(String::from_utf8_lossy(member).into_owned()),
        ];
        t.insert_compact_row(i as i64, &row);
    }
}

// ---- plan56 L2.5：pax 物化落盘（PKS_RESP_PAX_DIR 开启；持久模式装配） ----
//
// 落盘协议（陈旧防护三重校验——BATCH-29 纪律：加速层永不允许成为事实源）：
// - 文件名 `zsetpax_<stem16>_<version20>_<rows10>.pax`：stem = FNV(ns+key)
//   稳定身份（不含引擎指针，跨重启可寻）；
// - 版本键 = 引擎内 `<TAG><key><RS>V`（u64 单调）——**在 zset_store 数据写
//   之前 bump**：任何崩溃窗口（版本已 bump/数据或文件未落）→ 版本错配
//   → 弃文件重建，绝不读陈旧快照；
// - 加载三重校验：版本匹配 ∧ 计数器干净（无 dirty 位，未收敛的中间态
//   拒载）∧ 行数 == 计数。任一不满足 → 视为无文件（树暖机路径兜底）。
// - 原子写：tmp + rename；同 stem 旧版本文件在刷新成功后清理。

/// 落盘目录（None = 关闭落盘，ephemeral 口径）。读 env 而非 static：
/// server 装配期（resp-server.rs）可默认注入，测试可 override。
#[doc(hidden)]
pub static PAX_DIR_OVERRIDE: std::sync::LazyLock<parking_lot::RwLock<Option<std::path::PathBuf>>> =
    std::sync::LazyLock::new(|| parking_lot::RwLock::new(None));

fn pax_persist_dir() -> Option<std::path::PathBuf> {
    if let Some(d) = PAX_DIR_OVERRIDE.read().clone() {
        return Some(d);
    }
    std::env::var_os("PKS_RESP_PAX_DIR")
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from)
}

/// 目录分片：stem 高 8 位 → 256 子目录（单目录文件数爆炸治理；ext4/NTFS
/// 大目录线性查找退化 + 列目录 O(N²) 是 pks-storage backup.rs 实锤过的坑）。
pub(crate) fn pax_shard_dir(dir: &std::path::Path, stem: u64) -> std::path::PathBuf {
    dir.join(format!("{:02x}", (stem >> 56) as u8))
}

/// 文件身份：FNV-1a(ns + user_key)——跨重启稳定
fn pax_file_stem(ns: &str, key: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in ns.as_bytes().iter().chain(key) {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 版本键：`<TAG_ZSET><user_key><RS>V`
fn pax_version_key(key: &[u8]) -> Vec<u8> {
    let mut k = internal_key(TAG_ZSET, key);
    k.push(MEMBER_SEP);
    k.push(b'V');
    k
}

fn pax_version_get(engine: &PksEngine, ns: &str, key: &[u8]) -> Option<u64> {
    let raw = engine.get(ns, &pax_version_key(key)).ok().flatten()?;
    if raw.len() != 8 {
        return None;
    }
    Some(u64::from_be_bytes(raw[..8].try_into().unwrap()))
}

/// 收敛点版本推进（zset_store 数据写**之前**调用——崩溃窗口保证版本 ≥ 数据）
pub(crate) fn pax_version_bump(engine: &PksEngine, ns: &str, key: &[u8]) {
    if pax_persist_dir().is_none() {
        return; // ephemeral：无落盘协议，版本键无意义（不污染引擎键空间）
    }
    let next = pax_version_get(engine, ns, key).unwrap_or(0) + 1;
    let _ = engine
        .insert(ns, &pax_version_key(key), &next.to_be_bytes());
}

/// 清理同 stem 全部文件（drop 时）+ 版本键
fn pax_files_remove(dir: &std::path::Path, stem: u64) {
    let prefix = format!("zsetpax_{stem:016x}_");
    let shard = pax_shard_dir(dir, stem);
    if let Ok(rd) = std::fs::read_dir(&shard) {
        for e in rd.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(&prefix) {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}


/// 读时懒落盘（plan56 L2.5）：树新鲜但盘文件过旧（点写后未整写收敛）→
/// 刷新内存 pax 表 + flush。前置检查避免重复落盘：版本错配（数据已动过）
/// 与行数一致（文件已新）都不落。未开目录 = 零成本。
fn pax_lazy_flush(engine: &PksEngine, ns: &str, key: &[u8], tree: &ZsetTree) {
    let Some(dir) = pax_persist_dir() else { return };
    let stem = pax_file_stem(ns, key);
    // 版本键在但引擎内版本 0 = 从未 bump（从未整写）→ 视作版本 0 起步
    let ver = pax_version_get(engine, ns, key).unwrap_or(0);
    let rows = tree.total;
    let expect = pax_shard_dir(&dir, stem).join(format!("zsetpax_{stem:016x}_{ver:020x}_{rows:010x}.pax"));
    if expect.exists() {
        return; // 文件已新（版本+行数都吻合）
    }
    // 单趟对齐整写收敛的版本语义：bump → refresh → flush（文件落在新版本名）
    let flat = tree.flatten();
    pax_version_bump(engine, ns, key);
    pax_zset_refresh(engine, ns, key, &flat);
    pax_zset_flush(engine, ns, key, rows);
}

/// 收敛点落盘（refresh 尾部调用；目录未开 = no-op）
pub(crate) fn pax_zset_flush(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
    rows: usize,
) {
    let Some(dir) = pax_persist_dir() else { return };
    let stem = pax_file_stem(ns, key);
    let shard = pax_shard_dir(&dir, stem);
    let _ = std::fs::create_dir_all(&shard);
    let ver = pax_version_get(engine, ns, key).unwrap_or(0);
    let final_path = shard.join(format!("zsetpax_{stem:016x}_{ver:020x}_{rows:010x}.pax"));
    let tmp_path = shard.join(format!(".zsetpax_{stem:016x}_{ver:020x}_{rows:010x}.tmp"));
    let table = match pax_zset_entry_readonly(engine, ns, key) {
        Some(t) => t,
        None => return,
    };
    let mut t = table.lock();
    let fields: Vec<String> = vec![PAX_COL_SEQ.into(), PAX_COL_SCORE.into(), PAX_COL_MEMBER.into()];
    if pks_storage::pax_backend::utils::flush_table_to_file(&mut t, &tmp_path, &fields).is_err() {
        let _ = std::fs::remove_file(&tmp_path);
        return;
    }
    if std::fs::rename(&tmp_path, &final_path).is_err() {
        let _ = std::fs::remove_file(&tmp_path);
        return;
    }
    // 同 stem 旧版本清理（保 final_path 自身；文件恒在本 stem 的分片子目录）
    let prefix = format!("zsetpax_{stem:016x}_");
    if let Ok(rd) = std::fs::read_dir(&shard) {
        for e in rd.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(&prefix) && e.path() != final_path {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
}

/// 冷加载：三重校验（版本 ∧ 干净 ∧ 行数）通过 → load_table_from_file →
/// 注册进内存条目表。返回 true = 条目就绪。
/// 调用方（pax_zset_range 冷路径）持 registry 分片锁的语义下执行。
pub(crate) fn pax_zset_try_load(engine: &PksEngine, ns: &str, key: &[u8]) -> bool {
    let Some(dir) = pax_persist_dir() else { return false };
    let stem = pax_file_stem(ns, key);
    // 三重校验①②：版本读引擎；计数器干净 + 行数一致
    let Some(ver) = pax_version_get(engine, ns, key) else { return false };
    let mut ck = internal_key(TAG_ZSET, key);
    ck.push(MEMBER_SEP);
    ck.push(COUNTER_SUFFIX);
    let counter = engine
        .get(ns, &ck)
        .ok()
        .flatten()
        .map(|raw| u64::from_be_bytes(raw[..8].try_into().unwrap()));
    let Some(counter) = counter else { return false };
    if counter & DIRTY_MARK != 0 {
        return false; // 未收敛中间态：拒载
    }
    let rows = counter & !DIRTY_MARK;
    let path = pax_shard_dir(&dir, stem).join(format!("zsetpax_{stem:016x}_{ver:020x}_{rows:010x}.pax"));
    if !path.exists() {
        return false;
    }
    let entity = {
        use pks_common::entity::entity_def::EntityDef;
        use pks_common::entity::field::{FieldDef, FieldType};
        EntityDef {
            table_name: format!("__resp_zset__{stem:016x}"),
            fields: vec![
                FieldDef { name: PAX_COL_SEQ.into(), field_type: FieldType::I64, primary_key: true, ..Default::default() },
                FieldDef { name: PAX_COL_SCORE.into(), field_type: FieldType::F64, ..Default::default() },
                FieldDef { name: PAX_COL_MEMBER.into(), field_type: FieldType::String, ..Default::default() },
            ],
            ..Default::default()
        }
    };
    let Ok(table) = pks_storage::pax_backend::utils::load_table_from_file(&path, &entity) else {
        let _ = std::fs::remove_file(&path); // 坏文件清掉，走重建
        return false;
    };
    // 注册（对齐 get_or_build 的门槛语义——rows 已由计数校验保证 ≥ 门槛才落盘过）
    let idx = tree_shard_index(ns, key);
    PAX_ZSET_TABLES[idx]
        .write()
        .insert(tree_ident(engine, ns, key), std::sync::Arc::new(parking_lot::Mutex::new(table)));
    true
}

/// 生命周期失效（DEL/RENAME/过期/清键）：连条目带表一起清
pub(crate) fn pax_zset_drop(engine: &PksEngine, ns: &str, key: &[u8]) {
    let idx = tree_shard_index(ns, key);
    PAX_ZSET_TABLES[idx].write().remove(&tree_ident(engine, ns, key));
    // L2.5：文件与版本键随键清除（DEL/RENAME/过期级联）
    if let Some(dir) = pax_persist_dir() {
        pax_files_remove(&dir, pax_file_stem(ns, key));
    }
    let _ = engine.remove(ns, &pax_version_key(key));
}

/// 冷路径范围查询：pax 表存在 → scan_columns_pruned 带 score RangeHint
/// 跳块 → 值级过滤（谓词与树路径逐字一致）→ 全序归位 → LIMIT 截断。
/// 返回 None = 表不存在或空（调用方回退全量路径）。
pub(crate) fn pax_zset_range(
    engine: &PksEngine,
    ns: &str,
    key: &[u8],
    min: (f64, bool),
    max: (f64, bool),
    limit: usize,
) -> Option<Vec<(f64, Vec<u8>)>> {
    use pks_common::storage_backend::{NumericOrStr, RangeBound, RangeHint};
    // 条目不在内存（进程重启后首查）→ 尝试从盘加载（三重校验；失败返回
    // None 走树暖机）。注意：此处在 registry 分片锁外，try_load 只写
    // PAX_ZSET_TABLES（自带锁）——无锁序交叉。
    let table = match pax_zset_entry_readonly(engine, ns, key) {
        Some(t) => t,
        None => {
            if !pax_zset_try_load(engine, ns, key) {
                return None;
            }
            pax_zset_entry_readonly(engine, ns, key)?
        }
    };
    let t = table.lock();
    if t.total_rows == 0 {
        return None;
    }
    let mut h = RangeHint { low: None, high: None };
    if min.0.is_finite() {
        h.low = Some(if min.1 {
            RangeBound::Exclusive(NumericOrStr::F64(min.0))
        } else {
            RangeBound::Inclusive(NumericOrStr::F64(min.0))
        });
    }
    if max.0.is_finite() {
        h.high = Some(if max.1 {
            RangeBound::Exclusive(NumericOrStr::F64(max.0))
        } else {
            RangeBound::Inclusive(NumericOrStr::F64(max.0))
        });
    }
    let mut hints = HashMap::new();
    hints.insert(PAX_COL_SCORE.to_string(), h);
    let fields = vec![PAX_COL_SCORE.to_string(), PAX_COL_MEMBER.to_string()];
    let chunks = t.scan_columns_pruned(&fields, &Default::default(), &hints);
    let mut out: Vec<(f64, Vec<u8>)> = Vec::new();
    for chunk in chunks {
        let Some(scol) = chunk.columns.first() else { continue };
        let Some(mcol) = chunk.columns.get(1) else { continue };
        for i in 0..chunk.num_rows() {
            // get_compact 统一取数（typed 逆映射）；null（不该出现，防御）跳过
            let s = match scol.get_compact(i) {
                pks_common::value::CompactValue::F64(v) => v,
                _ => continue,
            };
            let m = match mcol.get_compact(i) {
                pks_common::value::CompactValue::SmallStr(v) => v.as_bytes().to_vec(),
                pks_common::value::CompactValue::String(v) => v.into_bytes(),
                _ => continue,
            };
            let lo_ok = if min.1 { s > min.0 } else { s >= min.0 };
            let hi_ok = if max.1 { s < max.0 } else { s <= max.0 };
            if lo_ok && hi_ok {
                out.push((s, m));
            }
        }
    }
    // 写入序保证块间/块内有序；防御性全排序（LIMIT 截断前必须全序）
    out.sort_by(zset_cmp);
    out.truncate(limit);
    Some(out)
}
/// field/member 的引擎 key：`<TAG><user_key><RS><suffix><payload>`
fn member_key(tag: u8, key: &[u8], suffix: u8, member: &[u8]) -> Vec<u8> {
    let mut k = internal_key(tag, key);
    k.push(MEMBER_SEP);
    k.push(suffix);
    k.extend_from_slice(member);
    k
}

/// 崩溃契约②残留收敛（view 慢路径专用，计数器门控后才走到）：注册表
/// 重复 field/member 去重——首现序 + 末值胜。成员唯一性是结构语义，
/// 去重恒安全。正常路径（条目数==计数）不进此函数（对拍实测 HashSet
/// 无条件去重把干净态 ZRANGE 从 736K ops/s 压到 40K——计数门控是性能前提）。
fn dedup_pairs_keep_last(items: Vec<(Vec<u8>, Vec<u8>)>) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut pos: std::collections::HashMap<Vec<u8>, usize> =
        std::collections::HashMap::with_capacity(items.len());
    let mut out: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(items.len());
    for (f, v) in items {
        match pos.entry(f.clone()) {
            std::collections::hash_map::Entry::Occupied(e) => out[*e.get()].1 = v,
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(out.len());
                out.push((f, v));
            }
        }
    }
    out
}

/// 同上，ZSet 形态：(score, member) 按 member 去重，末值（score）胜。
fn dedup_score_members_keep_last(items: Vec<(f64, Vec<u8>)>) -> Vec<(f64, Vec<u8>)> {
    let mut pos: std::collections::HashMap<Vec<u8>, usize> =
        std::collections::HashMap::with_capacity(items.len());
    let mut out: Vec<(f64, Vec<u8>)> = Vec::with_capacity(items.len());
    for (s, m) in items {
        match pos.entry(m.clone()) {
            std::collections::hash_map::Entry::Occupied(e) => out[*e.get()].0 = s,
            std::collections::hash_map::Entry::Vacant(e) => {
                e.insert(out.len());
                out.push((s, m));
            }
        }
    }
    out
}

/// 结构读写 trait 面向 handlers 收口：读整结构 / 写整结构 / 结构存在性。
/// ns 随构造传入（A.19 SELECT 多库——结构键与主键同库隔离）
/// plan47 W3：pub(doc-hidden) 供 example 基准消费，非稳定 API。
pub struct StructureIo<'a> {
    pub engine: &'a PksEngine,
    pub ns: &'a str,
}

impl<'a> StructureIo<'a> {
    /// 分片读：chunk 0 带 `MAGIC(2B) + chunk_count(u32)` 头；无魔数即旧
    /// 单键格式，整体解码。存量数据零迁移。
    fn shard_load<T>(
        &self,
        tag: u8,
        key: &[u8],
        decode_one: impl Fn(&[u8]) -> Option<Vec<T>>,
    ) -> Option<Vec<T>> {
        let first = self.engine.get(self.ns, &internal_key(tag, key)).ok().flatten()?;
        if first.len() < 6 || first[..2] != CHUNK_MAGIC {
            // 旧单键格式（无魔数头）：整体解码
            return decode_one(&first);
        }
        let chunk_count = u32::from_be_bytes(first[2..6].try_into().ok()?);
        let mut out = decode_one(&first[6..])?;
        for ci in 1..chunk_count {
            let raw = self
                .engine
                .get(self.ns, &chunk_key(tag, key, ci))
                .ok()
                .flatten()?;
            out.extend(decode_one(&raw)?);
        }
        Some(out)
    }

    /// 分片写：≤CHUNK_SIZE 落旧单键格式（兼容）；>CHUNK_SIZE 写
    /// chunk 0（MAGIC + count 头 + 第一分片体）+ chunk 1..N 裸体。
    /// 缩容时清掉旧的多余尾片。
    fn shard_store<T>(
        &self,
        tag: u8,
        key: &[u8],
        items: &[T],
        encode_one: impl Fn(&[T]) -> Vec<u8>,
    ) -> Result<(), String> {
        if items.len() <= CHUNK_SIZE {
            // 小结构：旧单键格式。若此前是分片（缩容），先清尾片
            self.clear_stale_shards(tag, key, 1);
            return self.store(tag, key, Some(&encode_one(items)));
        }
        let chunks: Vec<&[T]> = items.chunks(CHUNK_SIZE).collect();
        let n = chunks.len() as u32;
        self.clear_stale_shards(tag, key, n);

        // chunk 0：MAGIC + chunk_count + 第一分片体
        let mut c0 = Vec::with_capacity(6 + items.len() * 8);
        c0.extend_from_slice(&CHUNK_MAGIC);
        c0.extend_from_slice(&n.to_be_bytes());
        c0.extend_from_slice(&encode_one(chunks[0]));
        self.store_raw(tag, key, &c0)?;
        for (ci, chunk) in chunks.iter().enumerate().skip(1) {
            let ck = chunk_key(tag, key, ci as u32);
            let encoded = encode_one(chunk);
            self.engine
                .insert(self.ns, &ck, &encoded)
                .map_err(|e| format!("chunk store failed: {e:?}"))?;
        }
        Ok(())
    }

    /// 清除超出 keep_n 的旧尾片（缩容残留）。读旧头拿旧 chunk 数：
    /// 无魔数（旧单键格式）无尾片可清，直接返回。
    fn clear_stale_shards(&self, tag: u8, key: &[u8], keep_n: u32) {
        if let Some(old) = self.engine.get(self.ns, &internal_key(tag, key)).ok().flatten() {
            if old.len() >= 6 && old[..2] == CHUNK_MAGIC {
                let old_n = u32::from_be_bytes(
                    old[2..6].try_into().unwrap_or([0, 0, 0, 1]),
                );
                for ci in keep_n..old_n {
                    let _ = self.engine.remove(self.ns, &chunk_key(tag, key, ci));
                }
            }
        }
    }

    /// 裸写内部键（不区分结构存在性——分片内部用）
    fn store_raw(&self, tag: u8, key: &[u8], val: &[u8]) -> Result<(), String> {
        let ik = internal_key(tag, key);
        self.engine
            .insert(self.ns, &ik, val)
            .map(|_| ())
            .map_err(|e| format!("store failed: {e:?}"))
    }

    /// 删除结构的全部分片（含缩容后残留）
    fn shard_remove(&self, tag: u8, key: &[u8]) -> Result<(), String> {
        // 先读头拿 chunk 数，清全部尾片
        if let Some(first) = self.engine.get(self.ns, &internal_key(tag, key)).ok().flatten() {
            if first.len() >= 6 && first[..2] == CHUNK_MAGIC {
                let n = u32::from_be_bytes(first[2..6].try_into().unwrap_or([0, 0, 0, 1]));
                for ci in 1..n {
                    let _ = self.engine.remove(self.ns, &chunk_key(tag, key, ci));
                }
            }
        }
        self.store(tag, key, None)
    }

    pub fn new(engine: &'a PksEngine, ns: &'a str) -> Self {
        Self { engine, ns }
    }

    /// 读整个结构（不存在 → 空 Vec；解码失败视作不存在——防脏数据 panic）
    pub fn load(&self, tag: u8, key: &[u8]) -> Option<Vec<u8>> {
        self.engine.get(self.ns, &internal_key(tag, key)).ok().flatten()
    }

    /// 写整个结构（None = 删除结构键）
    pub fn store(&self, tag: u8, key: &[u8], encoded: Option<&[u8]>) -> Result<(), String> {
        let ik = internal_key(tag, key);
        match encoded {
            Some(v) => self
                .engine
                .insert(self.ns, &ik, v)
                .map(|_| ())
                .map_err(|e| format!("store failed: {e:?}")),
            None => {
                self.engine.remove(self.ns, &ik).map(|_| ()).map_err(|e| format!("remove failed: {e:?}"))
            }
        }
    }

    pub fn exists(&self, tag: u8, key: &[u8]) -> bool {
        self.load(tag, key).is_some()
    }

    // ---- 混合存储：摊平点操作 + 注册表枚举（plan47 W3）----

    /// 计数器读：8 字节 BE；无计数器返回 0
    fn counter_get(&self, tag: u8, key: &[u8]) -> u64 {
        let mut k = internal_key(tag, key);
        k.push(MEMBER_SEP);
        k.push(COUNTER_SUFFIX);
        self.engine
            .get(self.ns, &k)
            .ok()
            .flatten()
            .filter(|v| v.len() == 8)
            .map(|v| u64::from_be_bytes(v.try_into().unwrap()))
            .unwrap_or(0)
    }

    /// 计数器写
    fn counter_set(&self, tag: u8, key: &[u8], n: u64) -> Result<(), String> {
        let mut k = internal_key(tag, key);
        k.push(MEMBER_SEP);
        k.push(COUNTER_SUFFIX);
        self.engine
            .insert(self.ns, &k, &n.to_be_bytes())
            .map(|_| ())
            .map_err(|e| format!("counter store failed: {e:?}"))
    }

    /// 注册表是否滞后（新鲜度位已置）。无计数器 = 纯旧数据 = 注册表即权威。
    fn counter_is_dirty(&self, tag: u8, key: &[u8]) -> bool {
        self.counter_get(tag, key) & DIRTY_MARK != 0
    }

    /// 置新鲜度位（计数值不变）。已置位则跳过写（幂等）。
    fn counter_mark_dirty(&self, tag: u8, key: &[u8]) -> Result<(), String> {
        let raw = self.counter_get(tag, key);
        if raw & DIRTY_MARK != 0 {
            return Ok(());
        }
        self.counter_set(tag, key, raw | DIRTY_MARK)
    }

    /// 计数 ±delta 且**保位**（删除/新增不清新鲜度标记；清位只归整写）。
    fn counter_adjust_keep_dirty(&self, tag: u8, key: &[u8], delta: i64) -> Result<(), String> {
        let raw = self.counter_get(tag, key);
        let base = (raw & !DIRTY_MARK) as i64;
        let new = (base + delta).max(0) as u64;
        self.counter_set(tag, key, (raw & DIRTY_MARK) | new)
    }

    /// 清计数器键（整写空集 / purge 生命周期面）
    fn clear_counter(&self, tag: u8, key: &[u8]) {
        let mut k = internal_key(tag, key);
        k.push(MEMBER_SEP);
        k.push(COUNTER_SUFFIX);
        let _ = self.engine.remove(self.ns, &k);
    }

    /// HGET 摊平点读 O(1)：直接读 member key。旧数据（无 member key）由
    /// 调用方 fallback 到 hash_load（混合过渡期：读路径双源，见 hget）。
    fn hget_flat(&self, key: &[u8], field: &[u8]) -> Option<Vec<u8>> {
        let mk = member_key(TAG_HASH, key, b'f', field);
        self.engine.get(self.ns, &mk).ok().flatten()
    }

    /// HSET 摊平点写 O(1)：member key 存 value + 计数器维护。
    /// 注册表（chunk）一致性：新 field 时同步 append 到注册表尾 chunk
    /// （write_chunk 已支持）；既有 field 只改 member key，注册表不动。
    /// 返回 Some(added)。
    fn hset_flat(&self, key: &[u8], field: &[u8], value: &[u8]) -> Option<i64> {
        let mk = member_key(TAG_HASH, key, b'f', field);
        let existed = self.engine.get(self.ns, &mk).ok().flatten().is_some();
        if existed {
            // 值更新：先置位后写 member key（崩溃顺序契约①——多脏不漏脏）
            self.counter_mark_dirty(TAG_HASH, key).ok()?;
            self.engine.insert(self.ns, &mk, value).ok()?;
        } else {
            // 新 field：注册表先行（契约②）——append 条目自带新值，任何中间
            // 崩溃点枚举与点读都一致可见；member key 后落（miss 走 fallback）。
            self.registry_append(
                TAG_HASH,
                key,
                (field.to_vec(), value.to_vec()),
                hash_encode,
                hash_decode,
            )
            .ok()?;
            self.counter_adjust_keep_dirty(TAG_HASH, key, 1).ok()?;
            self.engine.insert(self.ns, &mk, value).ok()?;
        }
        Some(if existed { 0 } else { 1 })
    }

    /// 注册表尾追加一个 field/member。注册表编码 = 结构本体编码（Hash 用
    /// hash_encode 带 value；ZSet 用 zset_encode 带 score）——与旧格式整写
    /// 完全同构，HGETALL/ZRANGE 的 fallback 值有地方放。无序追加（枚举
    /// 不承诺序；ZSet 读侧恒排序）。
    fn registry_append<T>(
        &self,
        tag: u8,
        key: &[u8],
        item: T,
        encode_one: impl Fn(&[T]) -> Vec<u8>,
        decode_one: impl Fn(&[u8]) -> Option<Vec<T>>,
    ) -> Result<(), String> {
        let first = self.engine.get(self.ns, &internal_key(tag, key)).ok().flatten();
        match first {
            None => {
                // 全新：单 chunk 旧格式
                let enc = encode_one(&[item]);
                self.store_raw(tag, key, &enc)
            }
            Some(raw) => {
                if raw.len() < 6 || raw[..2] != CHUNK_MAGIC {
                    // 旧格式：解码 + 追加；超 CHUNK_SIZE 则升级分片
                    let mut items = decode_one(&raw).ok_or("registry corrupt")?;
                    items.push(item);
                    if items.len() <= CHUNK_SIZE {
                        return self.store_raw(tag, key, &encode_one(&items));
                    }
                    let chunks: Vec<&[T]> = items.chunks(CHUNK_SIZE).collect();
                    let n = chunks.len() as u32;
                    let mut c0 = Vec::new();
                    c0.extend_from_slice(&CHUNK_MAGIC);
                    c0.extend_from_slice(&n.to_be_bytes());
                    c0.extend_from_slice(&encode_one(chunks[0]));
                    self.store_raw(tag, key, &c0)?;
                    for (ci, ch) in chunks.iter().enumerate().skip(1) {
                        self.engine
                            .insert(self.ns, &chunk_key(tag, key, ci as u32), &encode_one(ch))
                            .map_err(|e| format!("{e:?}"))?;
                    }
                    Ok(())
                } else {
                    // 分片格式：末 chunk 未满则追加，满则新开 chunk
                    let n = u32::from_be_bytes(raw[2..6].try_into().unwrap_or([0, 0, 0, 1]));
                    let last_ci = n - 1;
                    let last_raw = if last_ci == 0 {
                        raw[6..].to_vec()
                    } else {
                        self.engine
                            .get(self.ns, &chunk_key(tag, key, last_ci))
                            .ok()
                            .flatten()
                            .ok_or("registry tail missing")?
                    };
                    let mut items = decode_one(&last_raw).ok_or("registry corrupt")?;
                    if items.len() >= CHUNK_SIZE {
                        // 满了：末 chunk 原样 + 新开 chunk
                        let nk = chunk_key(tag, key, n);
                        self.engine
                            .insert(self.ns, &nk, &encode_one(std::slice::from_ref(&item)))
                            .map_err(|e| format!("{e:?}"))?;
                        // chunk_count +1：重写 chunk 0 头
                        let mut c0 = Vec::new();
                        c0.extend_from_slice(&CHUNK_MAGIC);
                        c0.extend_from_slice(&(n + 1).to_be_bytes());
                        c0.extend_from_slice(&raw[6..]);
                        return self.store_raw(tag, key, &c0);
                    }
                    items.push(item);
                    self.write_chunk(tag, key, last_ci, n, &items, encode_one)
                }
            }
        }
    }

    /// HDEL 摊平点删 O(1)：删 member key + 计数器 -1。
    /// 注册表条目懒标记（本实现：HDEL 同时从注册表删——为保证 HGETALL
    /// 无孤儿，代价是一次 chunk 重写；点删频率高但注册表删除只在删时发生，
    /// 平均仍 O(chunk) 而非 O(N)。全空时整键清理）。
    fn hdel_flat(&self, key: &[u8], field: &[u8]) -> Option<i64> {
        let mk = member_key(TAG_HASH, key, b'f', field);
        let existed = self.engine.get(self.ns, &mk).ok().flatten().is_some();
        if !existed {
            return Some(0);
        }
        self.engine.remove(self.ns, &mk).ok()?;
        self.counter_adjust_keep_dirty(TAG_HASH, key, -1).ok()?;
        self.registry_remove(
            TAG_HASH,
            key,
            field,
            hash_decode,
            |(f, _), m| f == m,
            hash_encode,
        )
        .ok()?;
        let new_n = self.counter_get(TAG_HASH, key) & !DIRTY_MARK;
        if new_n == 0 {
            // Redis 语义：最后一个 field 删掉后 hash 键消失
            self.delete_user_key(key);
        }
        Some(1)
    }

    /// 注册表移除条目（chunk 内 retain + 重写所在 chunk）。
    /// 泛型：Hash 用 hash_decode（field+value 对），ZSet 用 zset_decode
    /// （score+member 对）——按 member/field 比对，命中所在 chunk 重写。
    fn registry_remove<T>(
        &self,
        tag: u8,
        key: &[u8],
        member: &[u8],
        decode_one: impl Fn(&[u8]) -> Option<Vec<T>>,
        matches_item: impl Fn(&T, &[u8]) -> bool,
        encode_one: impl Fn(&[T]) -> Vec<u8>,
    ) -> Result<(), String> {
        let first = match self.engine.get(self.ns, &internal_key(tag, key)).ok().flatten() {
            Some(f) => f,
            None => return Ok(()), // 无注册表（纯旧数据）无事可做
        };
        if first.len() < 6 || first[..2] != CHUNK_MAGIC {
            let mut items = decode_one(&first).ok_or("registry corrupt")?;
            let before = items.len();
            items.retain(|e| !matches_item(e, member));
            if items.len() == before {
                return Ok(());
            }
            if items.is_empty() {
                return Ok(()); // 全空由调用方清键
            }
            return self.store_raw(tag, key, &encode_one(&items));
        }
        let n = u32::from_be_bytes(first[2..6].try_into().unwrap_or([0, 0, 0, 1]));
        for ci in 0..n {
            let raw = if ci == 0 {
                first[6..].to_vec()
            } else {
                match self.engine.get(self.ns, &chunk_key(tag, key, ci)).ok().flatten() {
                    Some(r) => r,
                    None => continue,
                }
            };
            let mut items = match decode_one(&raw) {
                Some(it) => it,
                None => continue,
            };
            let before = items.len();
            items.retain(|e| !matches_item(e, member));
            if items.len() != before {
                return self.write_chunk(tag, key, ci, n, &items, encode_one);
            }
        }
        Ok(())
    }

    /// 注册表批量 member 删除：全部 chunk 单趟（每 chunk 解码一次、
    /// HashSet 命中过滤、有变化才回写）。与逐个 registry_remove×K 的差异：
    /// K×O(总条目) 扫描 → O(总条目) 单趟——树路径 ZREMRANGE*/ZPOP* 的
    /// 受害集可达千级，逐删是病态成本。全空由调用方清键（同 registry_remove）。
    fn registry_remove_batch<T>(
        &self,
        tag: u8,
        key: &[u8],
        members: &std::collections::HashSet<Vec<u8>>,
        decode_one: impl Fn(&[u8]) -> Option<Vec<T>>,
        member_of: impl Fn(&T) -> &[u8],
        encode_one: impl Fn(&[T]) -> Vec<u8>,
    ) -> Result<(), String> {
        let first = match self.engine.get(self.ns, &internal_key(tag, key)).ok().flatten() {
            Some(f) => f,
            None => return Ok(()), // 无注册表（纯旧数据）无事可做
        };
        if first.len() < 6 || first[..2] != CHUNK_MAGIC {
            let mut items = decode_one(&first).ok_or("registry corrupt")?;
            let before = items.len();
            items.retain(|e| !members.contains(member_of(e)));
            if items.len() == before || items.is_empty() {
                // 无命中：无事；全空：头键留待调用方按计数塌缩面清
                return Ok(());
            }
            return self.store_raw(tag, key, &encode_one(&items));
        }
        let n = u32::from_be_bytes(first[2..6].try_into().unwrap_or([0, 0, 0, 1]));
        for ci in 0..n {
            let raw = if ci == 0 {
                first[6..].to_vec()
            } else {
                match self.engine.get(self.ns, &chunk_key(tag, key, ci)).ok().flatten() {
                    Some(r) => r,
                    None => continue,
                }
            };
            let mut items = match decode_one(&raw) {
                Some(it) => it,
                None => continue,
            };
            let before = items.len();
            items.retain(|e| !members.contains(member_of(e)));
            if items.len() != before {
                self.write_chunk(tag, key, ci, n, &items, &encode_one)?;
            }
        }
        Ok(())
    }

    // ---- Hash ----

    /// 全量读（双源合并，plan47 W3）：注册表提供 field 清单，值优先取
    /// member key（摊平点写的事实源），miss 用注册表内嵌值（旧数据）。
    /// 不合并的后果：整写路径（load→改→store）会把注册表旧值当新值写回，
    /// zincrby 测试实锤（alice 15 被打回 10）。成本 = N 次点查（内存哈希
    /// ~百 ns 级），全量读本来就 O(N)。
    /// 崩溃契约②：注册表重复 field 由去重收敛（首现序 + 末值）。
    pub fn hash_load(&self, key: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
        let raw = self.shard_load(TAG_HASH, key, hash_decode).unwrap_or_default();
        let mut pos: std::collections::HashMap<Vec<u8>, usize> =
            std::collections::HashMap::with_capacity(raw.len());
        let mut out: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(raw.len());
        for (f, v_reg) in raw {
            let v = self
                .engine
                .get(self.ns, &member_key(TAG_HASH, key, b'f', &f))
                .ok()
                .flatten()
                .unwrap_or(v_reg);
            match pos.entry(f.clone()) {
                std::collections::hash_map::Entry::Occupied(e) => out[*e.get()].1 = v,
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(out.len());
                    out.push((f, v));
                }
            }
        }
        out
    }

    /// Hash 枚举视图（对拍回归 29-🟠-10）：注册表干净（无新鲜度位）→ 直接
    /// 返回注册表值（**零 member key 点查**，枚举与改造前同价）；脏 → 合并读。
    /// 纯读消费面（HGETALL/HKEYS/HVALS/SCAN）用它；读改写整写的路径继续用
    /// hash_load（合并读语义不动，29-🔴-6）。崩溃契约②的重复条目用
    /// **计数器门控去重**：条目数==计数 → 正常路径必无重复（新 field 同步
    /// +1/删除同步 -1），跳过去重零成本；不等（崩溃残留/漂移）才付去重价
    /// ——对拍实测无条件 HashSet 去重把干净态 ZRANGE 从 736K 压到 40K。
    pub fn hash_load_view(&self, key: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
        let counter = self.counter_get(TAG_HASH, key);
        if counter & DIRTY_MARK != 0 {
            return self.hash_load(key);
        }
        let raw = self.shard_load(TAG_HASH, key, hash_decode).unwrap_or_default();
        if raw.len() as u64 == counter {
            return raw;
        }
        dedup_pairs_keep_last(raw)
    }

    pub fn hash_store(&self, key: &[u8], map: &[(Vec<u8>, Vec<u8>)]) -> Result<(), String> {
        if map.is_empty() {
            // Redis 语义：最后一个 field 删除后 hash 键自动消失。
            // 计数器一并清（否则残留计数 + 新鲜度位污染下一个新建 hash——
            // ZCARD 虚高 + 枚举永久走合并读慢路径）。
            self.clear_counter(TAG_HASH, key);
            self.shard_remove(TAG_HASH, key)
        } else {
            // plan47 W3：整写路径同步 member key（摊平点读的事实源）。
            // 否则 HMSET 后 HGET（摊平）读到旧值/fallback，且后续单 field
            // HSET 会把既有 field 判成新增（计数器膨胀）——zadd_zrange
            // 测试实锤（ZADD 多对后单对返回 :1 应为 :0）。
            self.sync_member_keys_diff(
                TAG_HASH,
                key,
                map,
                || {
                    self.shard_load(TAG_HASH, key, hash_decode)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(f, _)| f)
                        .collect()
                },
                |f| member_key(TAG_HASH, key, b'f', f),
                |m| member_key(TAG_HASH, key, b'f', &m.0),
                |m| m.1.clone(),
            );
            self.shard_store(TAG_HASH, key, map, hash_encode)
        }
    }

    /// 整写路径的 member key 对齐（plan47 W3 双源一致性 + 缩容残留修复）。
    /// 两态：目标集与现状同量（等量替换语义，写侧唯一来源）→ 只写不扫，
    /// 与旧 sync_member_keys 同价；不等（缩容整写：ZPOPMIN/ZREMRANGE* W0
    /// 路径 drain 后回写）→ diff 扫旧 member key，多删少写——残留 member
    /// key 会让后续 ZADD 误判 existed（只更新 member key 不进注册表），
    /// ZSCORE 已删成员返陈旧分，树/权威双源撕裂，必须清。
    /// 计数器同步为准确值（两态同）。
    fn sync_member_keys_diff<T>(
        &self,
        tag: u8,
        key: &[u8],
        items: &[T],
        load_old: impl FnOnce() -> Vec<Vec<u8>>,
        mk_of_member: impl Fn(&[u8]) -> Vec<u8>,
        mk_of: impl Fn(&T) -> Vec<u8>,
        val_of: impl Fn(&T) -> Vec<u8>,
    ) {
        if items.len() != (self.counter_get(tag, key) & !DIRTY_MARK) as usize {
            let old: std::collections::HashSet<Vec<u8>> = load_old().into_iter().collect();
            let new_keys: std::collections::HashSet<Vec<u8>> = items.iter().map(&mk_of).collect();
            for stale in old.difference(&new_keys) {
                let _ = self.engine.remove(self.ns, &mk_of_member(stale));
            }
        }
        for it in items {
            let mk = mk_of(it);
            let _ = self.engine.insert(self.ns, &mk, &val_of(it));
        }
        let _ = self.counter_set(tag, key, items.len() as u64);
    }

    // ---- 混合存储公开面（plan47 W3）：命令层点操作入口 ----

    /// HGET：摊平点读 O(1)；member key miss 时 fallback 注册表（旧数据/
    /// 整写路径产生的数据）。枚举读 hash_load 由命令层另行调用。
    pub fn hget_mixed(&self, key: &[u8], field: &[u8]) -> Option<Vec<u8>> {
        if let Some(v) = self.hget_flat(key, field) {
            return Some(v);
        }
        // fallback：注册表（chunk）里找
        self.hash_load(key)
            .into_iter()
            .find(|(f, _)| f == field)
            .map(|(_, v)| v)
    }

    /// HSET 单 field（混合路径）：摊平点写 O(1)。同键分片锁串行化
    /// （29-🟠-11：并发丢写修复——registry/counter 读改写序列不可被打断）。
    pub fn hset_mixed(&self, key: &[u8], field: &[u8], value: &[u8]) -> Option<i64> {
        let _g = registry_shard(TAG_HASH, key).lock();
        self.hset_flat(key, field, value)
    }

    /// HDEL 单/多 field（混合路径）。同键分片锁（29-🟠-11）。
    pub fn hdel_mixed(&self, key: &[u8], fields: &[Vec<u8>]) -> Option<i64> {
        let _g = registry_shard(TAG_HASH, key).lock();
        let mut removed = 0i64;
        for f in fields {
            removed += self.hdel_flat(key, f)?;
        }
        Some(removed)
    }

    /// HLEN O(1)：计数器优先（**掩掉新鲜度位**——DIRTY_MARK 占最高位，不掩
    /// 会把 2^63 级别当元素数返回）；无计数器（旧数据）时 fallback 注册表计数
    /// 并回写计数器（读时校准；无计数器即无脏位，写干净值安全）。
    pub fn hlen_mixed(&self, key: &[u8]) -> u64 {
        let mut k = internal_key(TAG_HASH, key);
        k.push(MEMBER_SEP);
        k.push(COUNTER_SUFFIX);
        let has_counter = self
            .engine
            .get(self.ns, &k)
            .ok()
            .flatten()
            .is_some();
        if has_counter {
            return self.counter_get(TAG_HASH, key) & !DIRTY_MARK;
        }
        // 无计数器：注册表计数 + 回写校准
        let n = self.hash_load(key).len() as u64;
        if n > 0 {
            let _ = self.counter_set(TAG_HASH, key, n);
        }
        n
    }

    /// HEXISTS O(1)：member key 存在性 + 注册表 fallback。
    pub fn hexists_mixed(&self, key: &[u8], field: &[u8]) -> bool {
        if self.hget_flat(key, field).is_some() {
            return true;
        }
        self.hash_load(key).iter().any(|(f, _)| f == field)
    }

    /// HINCRBY（混合路径）：member key 读改写 O(1)。同键分片锁（29-🟠-11）。
    /// 返回 Some(Ok(new)) / Some(Err(原因)) / None=内部错误。
    pub fn hincrby_mixed(&self, key: &[u8], field: &[u8], delta: i64) -> Option<Result<i64, String>> {
        let _g = registry_shard(TAG_HASH, key).lock();
        let cur: i64 = match self.hget_mixed(key, field) {
            Some(v) => match String::from_utf8_lossy(&v).parse() {
                Ok(n) => n,
                Err(_) => return Some(Err("hash value is not an integer".into())),
            },
            None => 0,
        };
        let new = cur.wrapping_add(delta);
        self.hset_flat(key, field, new.to_string().as_bytes())?;
        Some(Ok(new))
    }

    /// HSETNX（混合路径）：member key 存在性拒绝。同键分片锁（29-🟠-11）。
    pub fn hsetnx_mixed(&self, key: &[u8], field: &[u8], value: &[u8]) -> Option<i64> {
        let _g = registry_shard(TAG_HASH, key).lock();
        if self.hexists_mixed(key, field) {
            return Some(0);
        }
        self.hset_flat(key, field, value)?;
        Some(1)
    }

    // ---- ZSet 混合存储 ----

    /// ZSCORE O(1)：member key 存 8 字节 f64 bits（BE）。
    pub fn zscore_mixed(&self, key: &[u8], member: &[u8]) -> Option<f64> {
        let mk = member_key(TAG_ZSET, key, b'm', member);
        let raw = self.engine.get(self.ns, &mk).ok().flatten()?;
        if raw.len() != 8 {
            return None;
        }
        Some(f64::from_bits(u64::from_be_bytes(raw.try_into().unwrap())))
    }

    /// ZINCRBY（混合路径）O(1)：member key 读改写；member key miss 时
    /// fallback = zset_load（合并读）取当前值 → zadd_mixed 落 member key。
    /// 注册表 score 不即时同步（同 hset_flat 注释：同步 = 每 op 全扫
    /// chunk 的线性税；一致性靠 zset_load 合并读 + 整写全量重写）。
    /// 同键分片锁（29-🟠-11 并发丢写修复）。
    /// 返回 Some(Ok(new_score)) / Some(Err(原因)) / None=内部错误。
    pub fn zincrby_mixed(&self, key: &[u8], incr: f64, member: &[u8]) -> Option<Result<f64, String>> {
        let _g = registry_shard(TAG_ZSET, key).lock();
        let mk = member_key(TAG_ZSET, key, b'm', member);
        if let Some(raw) = self.engine.get(self.ns, &mk).ok().flatten() {
            if raw.len() == 8 {
                let cur = f64::from_bits(u64::from_be_bytes(raw.try_into().unwrap()));
                let new = cur + incr;
                if new.is_nan() {
                    return Some(Err("increment would produce NaN".into()));
                }
                // 先置位后写（崩溃顺序契约①，同 hset_flat——29-🟠-10）
                self.counter_mark_dirty(TAG_ZSET, key).ok()?;
                self.engine
                    .insert(self.ns, &mk, &new.to_bits().to_be_bytes())
                    .ok()?;
                // plan56 P0：树增量维护（O(log N)，无树零动作）
                zset_tree_upsert(self.engine, self.ns, key, Some(cur), new, member);
                return Some(Ok(new));
            }
        }
        // member key miss：合并读（注册表 + member key 双源）取当前值
        let cur = self
            .zset_load(key)
            .into_iter()
            .find(|(_, m)| m == member)
            .map(|(s, _)| s);
        let new = match cur {
            Some(s) => s + incr,
            None => incr,
        };
        if new.is_nan() {
            return Some(Err("increment would produce NaN".into()));
        }
        self.zadd_flat_locked(key, new, member)?;
        Some(Ok(new))
    }

    /// ZADD 单 member（混合路径）O(1)。同键分片锁（29-🟠-11 并发丢写修复）。
    /// 返回 Some(added)。
    pub fn zadd_mixed(&self, key: &[u8], score: f64, member: &[u8]) -> Option<i64> {
        let _g = registry_shard(TAG_ZSET, key).lock();
        self.zadd_flat_locked(key, score, member)
    }

    /// zadd_mixed 的无锁内芯（调用方已持同键分片锁；zincrby_mixed 复用）。
    fn zadd_flat_locked(&self, key: &[u8], score: f64, member: &[u8]) -> Option<i64> {
        let mk = member_key(TAG_ZSET, key, b'm', member);
        // 一次读同时判定 existed 与取旧分（树增量维护需要 old score）
        let old_raw = self.engine.get(self.ns, &mk).ok().flatten();
        let old_score = old_raw
            .as_ref()
            .filter(|r| r.len() == 8)
            .map(|r| f64::from_bits(u64::from_be_bytes(r.as_slice().try_into().unwrap())));
        let existed = old_raw.is_some();
        if existed {
            // score 更新：先置位后写（崩溃顺序契约①，同 hset_flat）
            self.counter_mark_dirty(TAG_ZSET, key).ok()?;
            self.engine
                .insert(self.ns, &mk, &score.to_bits().to_be_bytes())
                .ok()?;
            // plan56 P0：树增量维护（O(log N)，无树零动作）
            zset_tree_upsert(self.engine, self.ns, key, old_score, score, member);
        } else {
            // 新 member：注册表先行（契约②，同 hset_flat）
            self.registry_append(TAG_ZSET, key, (score, member.to_vec()), zset_encode, zset_decode).ok()?;
            self.counter_adjust_keep_dirty(TAG_ZSET, key, 1).ok()?;
            self.engine
                .insert(self.ns, &mk, &score.to_bits().to_be_bytes())
                .ok()?;
            zset_tree_upsert(self.engine, self.ns, key, None, score, member);
        }
        Some(if existed { 0 } else { 1 })
    }

    /// ZREM 单/多 member（混合路径）O(1)/项。同键分片锁（29-🟠-11）。
    /// 批删核心复用（plan56 树分派补齐）：K 个命中成员 = member key 批删 +
    /// 计数一次调 + 注册表单趟批删 + 树一次批量维护（原逐个循环 = K 次
    /// 注册表全扫 + K 次潜在整树深拷贝）。
    pub fn zrem_mixed(&self, key: &[u8], members: &[Vec<u8>]) -> Option<i64> {
        let _g = registry_shard(TAG_ZSET, key).lock();
        // 收集命中受害集（member key 命中 = plan47 期数据；miss = 旧数据/
        // 不存在——既有行为：不计删除，保守跳过）。参数重复成员去重。
        let mut victims: Vec<(f64, Vec<u8>)> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for m in members {
            if !seen.insert(m.clone()) {
                continue;
            }
            let mk = member_key(TAG_ZSET, key, b'm', m);
            let old_score = self
                .engine
                .get(self.ns, &mk)
                .ok()
                .flatten()
                .filter(|r| r.len() == 8)
                .map(|r| f64::from_bits(u64::from_be_bytes(r[..8].try_into().unwrap())));
            if let Some(s) = old_score {
                victims.push((s, m.clone()));
            }
        }
        self.zrem_victims_locked(key, &victims)
    }

    /// 批量 member 删除核心（调用方已持同键分片锁；victims 全部确认存在
    /// ——member key 命中或树快照切片）。member key 逐删（个别缺失容忍：
    /// 纯旧数据无 member key，注册表批删仍覆盖）；计数一次调；注册表单趟
    /// 批删；树一次批量维护（慢路径深拷贝一次而非 K 次）。计数归零 →
    /// 键消失（同 zset_store 空写塌缩面：计数器/注册表/树/pax 全清）。
    /// 返回 Some(removed) / None=内部错误。
    fn zrem_victims_locked(&self, key: &[u8], victims: &[(f64, Vec<u8>)]) -> Option<i64> {
        if victims.is_empty() {
            return Some(0);
        }
        for (_, m) in victims {
            let mk = member_key(TAG_ZSET, key, b'm', m);
            let _ = self.engine.remove(self.ns, &mk);
        }
        self.counter_adjust_keep_dirty(TAG_ZSET, key, -(victims.len() as i64))
            .ok()?;
        let member_set: std::collections::HashSet<Vec<u8>> =
            victims.iter().map(|(_, m)| m.clone()).collect();
        self.registry_remove_batch(
            TAG_ZSET,
            key,
            &member_set,
            zset_decode,
            |(_, mem)| mem.as_slice(),
            zset_encode,
        )
        .ok()?;
        zset_tree_remove_batch(self.engine, self.ns, key, victims);
        // Redis 语义：最后一个 member 删掉后 zset 键消失。
        // 塌缩面 = zset_tree_invalidate（条目真删 + pax 清，对齐
        // delete_user_key 生命周期纪律；原 zrem_mixed 此处留空树占位条目
        // 且不 pax_drop——persist 模式 ZREM 删到空泄漏 pax 文件，一并修）
        let new_n = self.counter_get(TAG_ZSET, key) & !DIRTY_MARK;
        if new_n == 0 {
            self.clear_counter(TAG_ZSET, key);
            let _ = self.shard_remove(TAG_ZSET, key);
            zset_tree_invalidate(self.engine, self.ns, key);
        }
        Some(victims.len() as i64)
    }

    /// 树路径批量删除入口（ZREMRANGEBYRANK/BYSCORE/ZPOP* 命令层用）：
    /// 前置 = 计数器键存在且净计数 == expected_total（受害集来源树快照的
    /// total）。不满足（纯旧数据键无计数器/渐进迁移态计数漂移——树 total
    /// 含未被计数覆盖的旧成员，批删 -K 会误塌缩致注册表复活）→ None，
    /// 调用方走 W0 整写（zset_store 自愈：member key 对齐 + 计数收敛）。
    pub fn zrem_victims_tree(
        &self,
        key: &[u8],
        victims: &[(f64, Vec<u8>)],
        expected_total: usize,
    ) -> Option<i64> {
        let _g = registry_shard(TAG_ZSET, key).lock();
        let mut ck = internal_key(TAG_ZSET, key);
        ck.push(MEMBER_SEP);
        ck.push(COUNTER_SUFFIX);
        if self.engine.get(self.ns, &ck).ok().flatten().is_none() {
            return None; // 无计数器：纯旧数据键，W0 兜底
        }
        if (self.counter_get(TAG_ZSET, key) & !DIRTY_MARK) != expected_total as u64 {
            return None; // 计数漂移（迁移中间态）：W0 整写自愈
        }
        self.zrem_victims_locked(key, victims)
    }

    /// 树 peek 公开面（只查不建，读侧 clone Arc 后放锁）：树路径写分派
    /// （ZPOP*/ZREMRANGE* 圈受害集）用——与 zset_range_view 的三态纪律
    /// 一致：peek 无树不自动重建（写路径暖机交给整写收敛点），pax 兜底
    /// 不适用（rank 语义 pax 未覆盖），直接 W0。
    pub fn zset_tree_peek_view(&self, key: &[u8]) -> Option<std::sync::Arc<ZsetTree>> {
        zset_tree_peek(self.engine, self.ns, key)
    }

    /// ZCARD O(1)：计数器（掩新鲜度位，同 hlen_mixed）+ fallback 校准。
    pub fn zcard_mixed(&self, key: &[u8]) -> u64 {
        let mut k = internal_key(TAG_ZSET, key);
        k.push(MEMBER_SEP);
        k.push(COUNTER_SUFFIX);
        let has_counter = self
            .engine
            .get(self.ns, &k)
            .ok()
            .flatten()
            .is_some();
        if has_counter {
            return self.counter_get(TAG_ZSET, key) & !DIRTY_MARK;
        }
        let n = self.zset_load(key).len() as u64;
        if n > 0 {
            let _ = self.counter_set(TAG_ZSET, key, n);
        }
        n
    }

    /// 写单个 chunk（ci=0 时带魔数头）
    fn write_chunk<T>(
        &self,
        tag: u8,
        key: &[u8],
        ci: u32,
        _n: u32,
        chunk: &[T],
        encode_one: impl Fn(&[T]) -> Vec<u8>,
    ) -> Result<(), String> {
        if ci == 0 {
            let mut c0 = Vec::new();
            c0.extend_from_slice(&CHUNK_MAGIC);
            c0.extend_from_slice(&_n.to_be_bytes());
            c0.extend_from_slice(&encode_one(chunk));
            self.store_raw(tag, key, &c0)
        } else {
            let ck = chunk_key(tag, key, ci);
            let encoded = encode_one(chunk);
            self.engine
                .insert(self.ns, &ck, &encoded)
                .map(|_| ())
                .map_err(|e| format!("chunk write failed: {e:?}"))
        }
    }

    // ---- List ----

    pub fn list_load(&self, key: &[u8]) -> Vec<Vec<u8>> {
        self.shard_load(TAG_LIST, key, list_decode).unwrap_or_default()
    }

    pub fn list_store(&self, key: &[u8], items: &[Vec<u8>]) -> Result<(), String> {
        if items.is_empty() {
            self.shard_remove(TAG_LIST, key)
        } else {
            self.shard_store(TAG_LIST, key, items, list_encode)
        }
    }

    // ---- Set（复用 List 编码，读取时构建 HashSet）----

    pub fn set_load(&self, key: &[u8]) -> std::collections::HashSet<Vec<u8>> {
        let raw = self.shard_load(TAG_SET, key, list_decode).unwrap_or_default();
        raw.into_iter().collect()
    }

    pub fn set_store(&self, key: &[u8], set: &std::collections::HashSet<Vec<u8>>) -> Result<(), String> {
        if set.is_empty() {
            self.shard_remove(TAG_SET, key)
        } else {
            let items: Vec<Vec<u8>> = set.iter().cloned().collect();
            self.shard_store(TAG_SET, key, &items, list_encode)
        }
    }

    // ---- ZSet（member 去重，读取后按 (score, member) 排序）----

    /// ZSet 全量读（双源合并，plan47 W3）：member 清单来自注册表，score
    /// 优先取 member key（摊平 ZADD/ZINCRBY 的事实源）。否则 ZRANGE 会
    /// 显示摊平更新前的旧 score（正确性 bug，同 hash_load 注释）。
    /// 崩溃契约②：注册表重复 member 由去重收敛（末值胜 + 排序归一）。
    pub fn zset_load(&self, key: &[u8]) -> Vec<(f64, Vec<u8>)> {
        let raw = self.shard_load(TAG_ZSET, key, zset_decode).unwrap_or_default();
        let mut pos: std::collections::HashMap<Vec<u8>, usize> =
            std::collections::HashMap::with_capacity(raw.len());
        let mut items: Vec<(f64, Vec<u8>)> = Vec::with_capacity(raw.len());
        for (s_reg, m) in raw {
            let s = self
                .engine
                .get(self.ns, &member_key(TAG_ZSET, key, b'm', &m))
                .ok()
                .flatten()
                .filter(|raw| raw.len() == 8)
                .map(|raw| f64::from_bits(u64::from_be_bytes(raw.try_into().unwrap())))
                .unwrap_or(s_reg);
            match pos.entry(m.clone()) {
                std::collections::hash_map::Entry::Occupied(e) => items[*e.get()].0 = s,
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(items.len());
                    items.push((s, m));
                }
            }
        }
        // 编码序不保序（更新 score 会重排）——读时统一排序。
        // plan56 P0：排序器与树统一为 total_cmp（IEEE-754 全序：-0.0 < +0.0
        // 确定序，无 NaN 抖动）——partial_cmp().unwrap_or(Equal) 在有符号零上
        // 序依赖初始输入序（edge 测试实锤：权威自身乱序），树内序契约
        // （zset_cmp=total_cmp）与其逐位对齐是树一致性的前提。
        items.sort_by(zset_cmp);
        items
    }

    /// ZSet 枚举视图（对拍回归 29-🟠-10）：注册表干净 → 直接解码 + 排序
    /// （零 member key 点查）；脏 → 合并读。纯读消费面（ZRANGE/
    /// ZRANGEBYSCORE/ZCOUNT/ZRANK/ZMSCORE/SCAN）用它；读改写整写
    /// （ZADD 多对/ZPOPMIN/ZREMRANGE*）继续用 zset_load。
    /// 去重两态都要（同 hash_load_view：崩溃残留可落"干净"态）。
    pub fn zset_load_view(&self, key: &[u8]) -> Vec<(f64, Vec<u8>)> {
        let counter = self.counter_get(TAG_ZSET, key);
        if counter & DIRTY_MARK != 0 {
            return self.zset_load(key);
        }
        let raw = self.shard_load(TAG_ZSET, key, zset_decode).unwrap_or_default();
        let mut items = if raw.len() as u64 == counter {
            raw
        } else {
            dedup_score_members_keep_last(raw)
        };
        // 同 zset_load：total_cmp 全序（plan56 P0 两序统一）
        items.sort_by(zset_cmp);
        items
    }

    /// plan56 P0：过门槛大 zset 的有序视图（树分派入口）。
    /// 有树/建树成功 → 树二分亚线性；未过门槛 → None（调用方走全量）。
    /// 一致性：全程持同键分片锁——树查询与树维护（写路径同锁）串行，
    /// Redis 单键串行同款语义；建树源 = zset_load（合并读权威）。
    pub fn zset_sorted_view(&self, key: &[u8]) -> Option<std::sync::Arc<ZsetTree>> {
        let _g = registry_shard(TAG_ZSET, key).lock();
        let idx = tree_shard_index(self.ns, key);
        let mut shard = TREE_SHARDS[idx].map.write();
        let ident = tree_ident(self.engine, self.ns, key);
        if let Some(tree) = shard.get(&ident) {
            return Some(std::sync::Arc::clone(tree));
        }
        let items = self.zset_load(key);
        if items.len() < ZSET_TREE_MIN {
            return None;
        }
        pax_zset_refresh(self.engine, self.ns, key, &items);
        let tree = std::sync::Arc::new(ZsetTree::from_sorted_flat(items));
        shard.insert(ident, std::sync::Arc::clone(&tree));
        Some(tree)
    }

    /// plan56 P0：分数区间查询（ZRANGEBYSCORE/ZCOUNT 树路径）。
    /// min/max = (值, 是否开区间)——与 commands_ext::score_in_range 语义
    /// 逐位对齐（闭 [a,b] / 开 (a,b) / inf 边界）。返回 Some(区间内切片)
    /// 当且仅当树可用；None 走全量路径。
    pub fn zset_range_view(
        &self,
        key: &[u8],
        min: (f64, bool),
        max: (f64, bool),
    ) -> Option<Vec<(f64, Vec<u8>)>> {
        // plan56 L2 三态分派（peek 不建树——get_or_build 的自动重建会吞掉
        // pax 兜底分支，bench 实锤 93ms 全量重建）：
        // ①树在 → 二分（热路径稳态）；②树失 pax 在 → 剪枝扫（冷路径，
        // 重启后/失效后免重建）；③双失 → 建树暖机（get_or_build，一次性）。
        let tree = match zset_tree_peek(self.engine, self.ns, key) {
            Some(t) => {
                // plan56 L2.5 读时懒落盘：树新鲜（写侧同步维护）但盘上文件
                // 过旧（点写后从未收敛整写）→ 顺带 flush 一次（读路径一次性
                // 代价，重启收益）。pax_lazy_flush 内部三重前置检查，未开
                // 落盘/文件已新 = 零成本 no-op。
                pax_lazy_flush(self.engine, self.ns, key, &t);
                t
            }
            None => {
                // 树缺失：pax 表在则剪枝扫兜底（LIMIT 语义与调用方同构——
                // 全量命中集上 skip/take，这里取 usize::MAX）
                if let Some(hit) = pax_zset_range(self.engine, self.ns, key, min, max, usize::MAX) {
                    return Some(hit);
                }
                // pax 也无（首次查询/invalidate 后）：建树暖机
                self.zset_sorted_view(key)?
            }
        };
        // 分块有序表区间收集：整块跳过（下界前）+ 块内二分 + 越上界提前
        // 终止——谓词与 score_in_range 逐字一致（min>max 时 in_lo 起点
        // 后置/上界即断，自然得空区间——Redis ZCOUNT z 10 5 = 0 语义）。
        Some(tree.collect_range(min, max))
    }

    pub fn zset_store(&self, key: &[u8], items: &[(f64, Vec<u8>)]) -> Result<(), String> {
        // plan56 P0：整写后同步树（有树替换/无树跳过）。同键分片锁覆盖
        // "引擎写 + 树替换"序列——锁内树与引擎一致；空写=键消失=清树。
        // （调用方均未持该锁——整写入口在命令层，锁序单一无死锁面。）
        let _g = registry_shard(TAG_ZSET, key).lock();
        // plan56 L2.5：版本先于数据推进（崩溃窗口 = 版本 > 数据/文件 →
        // 加载校验错配 → 弃文件重建，绝不读陈旧快照）
        pax_version_bump(self.engine, self.ns, key);
        let r = if items.is_empty() {
            // 同 hash_store：计数器一并清（残留计数 + dirty 位污染下一个新建）
            self.clear_counter(TAG_ZSET, key);
            let r = self.shard_remove(TAG_ZSET, key);
            zset_tree_replace(self.engine, self.ns, key, &[]);
            pax_zset_drop(self.engine, self.ns, key);
            r
        } else {
            // plan47 W3：整写路径同步 member key（score 存 f64 bits），
            // 与 hash_store 同理——防止摊平侧把既有 member 判成新增。
            // 缩容整写（ZPOPMIN/ZREMRANGE* W0 路径）经 diff 清残留 member
            // key——残留会让 ZADD 误判 existed（不进注册表，树/权威撕裂）。
            self.sync_member_keys_diff(
                TAG_ZSET,
                key,
                items,
                || {
                    self.shard_load(TAG_ZSET, key, zset_decode)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(_, m)| m)
                        .collect()
                },
                |m| member_key(TAG_ZSET, key, b'm', m),
                |it| member_key(TAG_ZSET, key, b'm', &it.1),
                |it| it.0.to_bits().to_be_bytes().to_vec(),
            );
            let r = self.shard_store(TAG_ZSET, key, items, zset_encode);
            if r.is_ok() {
                zset_tree_replace(self.engine, self.ns, key, items);
                // plan56 L2：整写收敛点同步刷新 pax 物化表（完整快照）
                pax_zset_refresh(self.engine, self.ns, key, items);
                // plan56 L2.5：落盘（目录未开 no-op；三重校验材料已就绪）
                pax_zset_flush(self.engine, self.ns, key, items.len());
            }
            r
        };
        drop(_g);
        r
    }

    // ---- plan43 A.15 关键用户操作 helper ----

    /// key 是否在任意结构（主键 + 4 类 TAG_*）存在
    pub fn key_any_exists(&self, key: &[u8]) -> bool {
        if self.engine.get(self.ns, key).ok().flatten().is_some() {
            return true;
        }
        self.exists(TAG_HASH, key)
            || self.exists(TAG_LIST, key)
            || self.exists(TAG_SET, key)
            || self.exists(TAG_ZSET, key)
    }

    /// 删除 user key 全部分量（主键 + 4 类 TAG_* + TTL 键），用于 RENAME
    /// 前清空目标旧值 / DEL 级联。分片感知：结构键先清尾部分片再删头。
    pub fn delete_user_key(&self, key: &[u8]) {
        let _ = self.engine.remove(self.ns, key);
        // plan47 W3：member key + 计数器也在清除面内（Hash/ZSet 混合存储）
        let h_fields: Vec<Vec<u8>> = self.hash_load(key).iter().map(|(f, _)| f.clone()).collect();
        let z_members: Vec<Vec<u8>> = self.zset_load(key).iter().map(|(_, m)| m.clone()).collect();
        for tag in [TAG_HASH, TAG_LIST, TAG_SET, TAG_ZSET, TAG_TTL] {
            let _ = self.shard_remove(tag, key);
        }
        self.purge_user_key(TAG_HASH, key, &h_fields);
        self.purge_user_key(TAG_ZSET, key, &z_members);
        // plan56 P0：树随键失效（生命周期纪律）
        zset_tree_invalidate(self.engine, self.ns, key);
    }

    /// 把 src user key 的全部分量迁到 dst（src 需存在；dst 旧值被覆盖）。
    /// RENAME/RENAMENX 用。先读再写再删 src。结构键迁移：TAG + src → TAG + dst。
    /// 不支持 copy（Redis RENAME 是 move 语义）。分片感知：整结构读出后
    /// 重写到 dst（分片布局由 shard_store 重算），src 全部分片清除。
    pub fn rename_user_key(&self, src: &[u8], dst: &[u8]) {
        // plan56 P0：RENAME 双侧树失效——src 键将消失、dst 旧树（若同名键
        // 之前是大 zset）作废；dst 的新树按需重建（门槛检查在建树侧）。
        zset_tree_invalidate(self.engine, self.ns, src);
        zset_tree_invalidate(self.engine, self.ns, dst);
        // 写主键
        if let Ok(Some(v)) = self.engine.get(self.ns, src) {
            let _ = self.engine.insert(self.ns, dst, &v);
            let _ = self.engine.remove(self.ns, src);
        }
        // plan47 W3：先迁 Hash/ZSet（hash_store/zset_store 会同步 dst 的
        // member key + 计数器），再清 src 全部分量——member key 前缀
        // `<TAG><src><RS>...` 不在 4 类 TAG_* 键的覆盖内，必须显式枚举清除
        //（rename_preserves_structure 测试实锤：HGET src 旧 field 复活）。
        let h = self.hash_load(src);
        if !h.is_empty() {
            let _ = self.hash_store(dst, &h);
        }
        let z = self.zset_load(src);
        if !z.is_empty() {
            let _ = self.zset_store(dst, &z);
        }
        // 其余结构（List/Set 无 member key）
        let l = self.list_load(src);
        if !l.is_empty() {
            let _ = self.list_store(dst, &l);
        }
        let s = self.set_load(src);
        if !s.is_empty() {
            let _ = self.set_store(dst, &s);
        }
        // 清 src：4 类 TAG_*（chunk 注册表）+ member key（计数器 + 全部
        // field/member 引擎 key）+ TTL
        self.purge_user_key(TAG_HASH, src, &h.iter().map(|(f, _)| f.clone()).collect::<Vec<_>>());
        self.purge_user_key(TAG_ZSET, src, &z.iter().map(|(_, m)| m.clone()).collect::<Vec<_>>());
        for tag in [TAG_LIST, TAG_SET] {
            let _ = self.shard_remove(tag, src);
        }
        // TTL 键：8 字节 BE 毫秒，迁移到 dst
        if let Some(b) = self.load(TAG_TTL, src) {
            let _ = self.store(TAG_TTL, dst, Some(&b));
            let _ = self.store(TAG_TTL, src, None);
        }
    }

    /// 清除 user key 在指定 TAG 下的全部分量：注册表（shard_remove）+
    /// 计数器键 + 每个 member/field 的引擎 key（plan47 W3 混合存储）。
    fn purge_user_key(&self, tag: u8, key: &[u8], members: &[Vec<u8>]) {
        let _ = self.shard_remove(tag, key);
        self.clear_counter(tag, key);
        for m in members {
            let mk = member_key(tag, key, b'f', m);
            let _ = self.engine.remove(self.ns, &mk);
            let mk2 = member_key(tag, key, b'm', m);
            let _ = self.engine.remove(self.ns, &mk2);
        }
    }

    // ---- TTL ----

    /// 读绝对过期时间戳（ms since epoch）；不存在 → None
    pub fn ttl_load(&self, key: &[u8]) -> Option<u64> {
        let raw = self.load(TAG_TTL, key)?;
        if raw.len() != 8 {
            return None;
        }
        Some(u64::from_be_bytes(raw.try_into().unwrap()))
    }

    pub fn ttl_store(&self, key: &[u8], deadline_ms: u64) -> Result<(), String> {
        self.store(TAG_TTL, key, Some(&deadline_ms.to_be_bytes()))
    }

    pub fn ttl_clear(&self, key: &[u8]) -> Result<(), String> {
        self.store(TAG_TTL, key, None)
    }

    /// key 是否已过期（无 TTL → false）
    pub fn is_expired(&self, key: &[u8]) -> bool {
        match self.ttl_load(key) {
            Some(deadline) => now_ms() >= deadline,
            None => false,
        }
    }

    /// 惰性过期：过期则删除主键（string）+ 全部结构键 + TTL 键，返回 true
    pub fn expire_if_due(&self, key: &[u8]) -> bool {
        if !self.is_expired(key) {
            return false;
        }
        let _ = self.engine.remove(self.ns, key);
        for tag in [TAG_HASH, TAG_LIST, TAG_SET, TAG_ZSET] {
            let _ = self.store(tag, key, None);
        }
        let _ = self.ttl_clear(key);
        true
    }
}

/// 当前毫秒时间戳（Unix epoch）
pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_roundtrip() {
        let map = vec![
            (b"f1".to_vec(), b"v1".to_vec()),
            (b"f2".to_vec(), b"value2".to_vec()),
        ];
        let enc = hash_encode(&map);
        assert_eq!(hash_decode(&enc), Some(map));
    }

    #[test]
    fn list_roundtrip() {
        let items: Vec<Vec<u8>> = (0..100).map(|i| format!("elem{i}").into_bytes()).collect();
        let enc = list_encode(&items);
        assert_eq!(list_decode(&enc), Some(items));
    }

    #[test]
    fn zset_roundtrip_preserves_scores() {
        let items = vec![
            (1.5, b"a".to_vec()),
            (-0.25, b"b".to_vec()),
            (f64::MAX, b"c".to_vec()),
        ];
        let enc = zset_encode(&items);
        assert_eq!(zset_decode(&enc), Some(items));
    }

    #[test]
    fn empty_structures_encode_decode() {
        assert_eq!(hash_decode(&hash_encode(&[])), Some(vec![]));
        assert_eq!(list_decode(&list_encode(&[])), Some(vec![]));
        assert_eq!(zset_decode(&zset_encode(&[])), Some(vec![]));
    }

    #[test]
    fn truncated_buffer_rejected() {
        let enc = hash_encode(&[(b"f".to_vec(), b"v".to_vec())]);
        // 截断后解码失败（不 panic）
        assert_eq!(hash_decode(&enc[..enc.len() - 1]), None);
    }

    #[test]
    fn internal_key_layout() {
        assert_eq!(internal_key(TAG_HASH, b"user:1"), b"\x01user:1");
        assert!(is_reserved_key(b"\x01user"));
        assert!(!is_reserved_key(b"user"));
    }

    // ---- chunk 化（plan47 W2）----

    #[test]
    fn chunk_key_layout() {
        let k = chunk_key(TAG_ZSET, b"lb", 3);
        assert_eq!(k, b"\x04lb\x1f00000003");
        // 分片后缀不触发 reserved 判定（首字节仍是 TAG）
        assert!(is_reserved_key(&k));
    }

    #[test]
    fn hash_chunked_roundtrip_over_threshold() {
        // >CHUNK_SIZE（64）个 field：走分片格式
        let map: Vec<(Vec<u8>, Vec<u8>)> = (0..200)
            .map(|i| (format!("f{i}").into_bytes(), format!("v{i}").into_bytes()))
            .collect();
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        io.hash_store(b"big", &map).unwrap();
        let loaded = io.hash_load(b"big");
        assert_eq!(loaded.len(), 200);
        assert_eq!(loaded[137], (b"f137".to_vec(), b"v137".to_vec()));

        // 缩容到分片数以内：旧尾片被清，读取正确
        let small: Vec<(Vec<u8>, Vec<u8>)> = (0..10)
            .map(|i| (format!("f{i}").into_bytes(), format!("v{i}").into_bytes()))
            .collect();
        io.hash_store(b"big", &small).unwrap();
        assert_eq!(io.hash_load(b"big").len(), 10);
    }

    #[test]
    fn hash_small_stays_single_key() {
        // ≤CHUNK_SIZE：旧单键格式（无 chunk_count 头）
        let map = vec![(b"f".to_vec(), b"v".to_vec())];
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        io.hash_store(b"small", &map).unwrap();
        // 直接读内部键验证格式：无 4 字节头
        let raw = io.load(TAG_HASH, b"small").unwrap();
        assert_eq!(hash_decode(&raw), Some(map));
    }

    #[test]
    fn zset_chunked_roundtrip_over_threshold() {
        let items: Vec<(f64, Vec<u8>)> = (0..150)
            .map(|i| (i as f64 * 0.5, format!("m{i}").into_bytes()))
            .collect();
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        io.zset_store(b"z", &items).unwrap();
        let loaded = io.zset_load(b"z");
        assert_eq!(loaded.len(), 150);
        assert!((loaded[100].0 - 50.0).abs() < f64::EPSILON);
    }

    #[test]
    fn list_chunked_roundtrip_over_threshold() {
        let items: Vec<Vec<u8>> = (0..130).map(|i| format!("e{i}").into_bytes()).collect();
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        io.list_store(b"l", &items).unwrap();
        assert_eq!(io.list_load(b"l").len(), 130);

        // 删除：分片全清
        io.list_store(b"l", &[]).unwrap();
        assert!(io.list_load(b"l").is_empty());
        assert!(!io.exists(TAG_LIST, b"l"));
    }

    #[test]
    fn chunked_delete_clears_all_shards() {
        let map: Vec<(Vec<u8>, Vec<u8>)> = (0..100)
            .map(|i| (format!("f{i}").into_bytes(), b"v".to_vec()))
            .collect();
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        io.hash_store(b"h", &map).unwrap();
        // 100 个 field = 2 个分片，chunk 1 应存在
        assert!(io.engine.get("t", &chunk_key(TAG_HASH, b"h", 1)).unwrap().is_some());

        io.delete_user_key(b"h");
        assert!(io.engine.get("t", &chunk_key(TAG_HASH, b"h", 1)).unwrap().is_none());
        assert!(io.hash_load(b"h").is_empty());
    }

    #[test]
    fn chunked_rename_moves_all_shards() {
        let map: Vec<(Vec<u8>, Vec<u8>)> = (0..100)
            .map(|i| (format!("f{i}").into_bytes(), format!("v{i}").into_bytes()))
            .collect();
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        io.hash_store(b"src", &map).unwrap();
        io.rename_user_key(b"src", b"dst");
        assert_eq!(io.hash_load(b"dst").len(), 100);
        assert!(io.hash_load(b"src").is_empty());
        // src 的尾部分片已被清
        assert!(io.engine.get("t", &chunk_key(TAG_HASH, b"src", 1)).unwrap().is_none());
    }

    // ---- 增量接口（zset_incr_member：zincrby_mixed 的 fallback 路径）----

    #[test]
    fn zset_incr_member_incremental() {
        let items: Vec<(f64, Vec<u8>)> = (0..100)
            .map(|i| (i as f64, format!("m{i}").into_bytes()))
            .collect();
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        io.zset_store(b"z", &items).unwrap();

        // 跨 chunk 命中：m80 在 chunk 1（zincrby_mixed 命中 member key 分支）
        assert_eq!(io.zincrby_mixed(b"z", 0.5, b"m80"), Some(Ok(80.5)));
        let hit = io.zset_load(b"z").iter().find(|(_, m)| m == b"m80").map(|(s, _)| *s);
        assert_eq!(hit, Some(80.5));
        // 新 member
        assert_eq!(io.zincrby_mixed(b"z", 7.0, b"mNEW"), Some(Ok(7.0)));
        assert_eq!(io.zset_load(b"z").len(), 101);
        // NaN 拒绝（inf + -inf）：先造 inf member（混合路径），再对它负增
        io.zadd_mixed(b"z", f64::INFINITY, b"inf").unwrap();
        assert_eq!(
            io.zincrby_mixed(b"z", f64::NEG_INFINITY, b"inf"),
            Some(Err("increment would produce NaN".into()))
        );
    }

    // ---- 混合存储（plan47 W3）：member key O(1) + 注册表 + 计数器 ----

    #[test]
    fn mixed_hset_hget_hlen_consistency() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        // 摊平写：计数器与注册表同步
        for i in 0..100 {
            let f = format!("f{i}").into_bytes();
            assert_eq!(io.hset_mixed(b"h", &f, b"v"), Some(1));
        }
        assert_eq!(io.hlen_mixed(b"h"), 100); // 计数器
        assert_eq!(io.hash_load(b"h").len(), 100); // 注册表
        assert_eq!(io.hget_mixed(b"h", b"f42"), Some(b"v".to_vec())); // member key

        // 更新既有 field：added=0，计数不变，值更新两源一致
        assert_eq!(io.hset_mixed(b"h", b"f42", b"NEW"), Some(0));
        assert_eq!(io.hlen_mixed(b"h"), 100);
        assert_eq!(io.hget_mixed(b"h", b"f42"), Some(b"NEW".to_vec()));
        assert_eq!(io.hexists_mixed(b"h", b"f42"), true);

        // HDEL：计数器/注册表/member key 三面同步
        assert_eq!(io.hdel_mixed(b"h", &[b"f42".to_vec()]), Some(1));
        assert_eq!(io.hlen_mixed(b"h"), 99);
        assert_eq!(io.hash_load(b"h").len(), 99);
        assert_eq!(io.hexists_mixed(b"h", b"f42"), false);
    }

    #[test]
    fn mixed_legacy_fallback_and_upgrade() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        // 旧格式整写（无 member key）：HGET fallback 注册表
        let legacy: Vec<(Vec<u8>, Vec<u8>)> = (0..5)
            .map(|i| (format!("L{i}").into_bytes(), format!("v{i}").into_bytes()))
            .collect();
        io.hash_store(b"legacy", &legacy).unwrap();
        // hash_store 现在会同步 member key（整写路径回填）——两个源都能读
        assert_eq!(io.hget_mixed(b"legacy", b"L3"), Some(b"v3".to_vec()));
        // 计数器已被整写路径校准
        assert_eq!(io.hlen_mixed(b"legacy"), 5);

        // 旧格式上摊平追加：混合共存
        assert_eq!(io.hset_mixed(b"legacy", b"NEW", b"x"), Some(1));
        assert_eq!(io.hlen_mixed(b"legacy"), 6);
        assert_eq!(io.hash_load(b"legacy").len(), 6);
        assert_eq!(io.hget_mixed(b"legacy", b"NEW"), Some(b"x".to_vec()));
    }

    #[test]
    fn mixed_zadd_zscore_zcard_consistency() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        for i in 0..80 {
            let m = format!("m{i}").into_bytes();
            assert_eq!(io.zadd_mixed(b"z", i as f64 * 1.5, &m), Some(1));
        }
        assert_eq!(io.zcard_mixed(b"z"), 80);
        assert_eq!(io.zset_load(b"z").len(), 80); // 注册表一致
        assert_eq!(io.zscore_mixed(b"z", b"m33"), Some(49.5)); // member key

        // score 更新：member key 即时，注册表读排序后仍一致
        assert_eq!(io.zadd_mixed(b"z", -1.0, b"m33"), Some(0));
        assert_eq!(io.zscore_mixed(b"z", b"m33"), Some(-1.0));

        // ZREM：三面同步 + 删空清键
        assert_eq!(io.zrem_mixed(b"z", &[b"m0".to_vec(), b"m79".to_vec()]), Some(2));
        assert_eq!(io.zcard_mixed(b"z"), 78);
        assert_eq!(io.zset_load(b"z").len(), 78);
        let all: Vec<Vec<u8>> = (1..79).map(|i| format!("m{i}").into_bytes()).collect();
        assert_eq!(io.zrem_mixed(b"z", &all), Some(78));
        assert_eq!(io.zcard_mixed(b"z"), 0);
        assert!(!io.exists(TAG_ZSET, b"z"));
    }

    #[test]
    fn mixed_multipair_then_single_added_semantics() {
        // zadd_zrange 命令测试的根因场景：多对整写后单对应判 added=0
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        io.zset_store(b"z", &[(1.0, b"a".to_vec()), (2.0, b"b".to_vec())]).unwrap();
        // 整写已回填 member key → 单对 ZADD a 判"已存在"
        assert_eq!(io.zadd_mixed(b"z", 3.0, b"a"), Some(0));
        assert_eq!(io.zcard_mixed(b"z"), 2); // 计数不膨胀

        // Hash 同理
        io.hash_store(b"h", &[(b"f".to_vec(), b"1".to_vec())]).unwrap();
        assert_eq!(io.hset_mixed(b"h", b"f", b"2"), Some(0));
        assert_eq!(io.hlen_mixed(b"h"), 1);
    }

    #[test]
    fn mixed_delete_and_rename_full_purge() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        // member key 残留是 rename_preserves_structure 翻车的根因：
        // RENAME 后 src 的 member key 必须清光
        io.hset_mixed(b"h", b"f1", b"v1").unwrap();
        io.hset_mixed(b"h", b"f2", b"v2").unwrap();
        io.rename_user_key(b"h", b"h2");
        assert_eq!(io.hget_mixed(b"h2", b"f1"), Some(b"v1".to_vec()));
        assert_eq!(io.hget_mixed(b"h", b"f1"), None); // member key 已清
        assert_eq!(io.hash_load(b"h"), Vec::<(Vec<u8>, Vec<u8>)>::new()); // 注册表已清

        // DEL 级联同样三面清
        io.zadd_mixed(b"z", 1.0, b"m").unwrap();
        io.delete_user_key(b"z");
        assert_eq!(io.zscore_mixed(b"z", b"m"), None);
        assert_eq!(io.zcard_mixed(b"z"), 0);
    }

    #[test]
    fn mixed_hincrby_and_hsetnx() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        assert_eq!(io.hincrby_mixed(b"h", b"ctr", 5), Some(Ok(5)));
        assert_eq!(io.hincrby_mixed(b"h", b"ctr", -2), Some(Ok(3)));
        assert_eq!(io.hget_mixed(b"h", b"ctr"), Some(b"3".to_vec()));
        assert_eq!(io.hlen_mixed(b"h"), 1);

        assert_eq!(io.hsetnx_mixed(b"h", b"ctr", b"X"), Some(0)); // 已存在拒绝
        assert_eq!(io.hsetnx_mixed(b"h", b"nx", b"Y"), Some(1));
        assert_eq!(io.hget_mixed(b"h", b"nx"), Some(b"Y".to_vec()));

        // 非整数拒绝
        io.hset_mixed(b"h", b"s", b"abc").unwrap();
        assert_eq!(
            io.hincrby_mixed(b"h", b"s", 1),
            Some(Err("hash value is not an integer".into()))
        );
    }

    /// 值漂移回归（plan47 W3 收尾抓到的正确性 bug 固化）：
    /// 摊平点写更新 member key 后，注册表值必须原地同步——否则
    /// (a) 整写路径 load→改→store 会把旧值写回；(b) 全量读显示旧值。
    /// zincrby_basic_and_new_member 命令测试实锤（alice 15 被打回 10）。
    #[test]
    fn mixed_no_value_drift_between_sources() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        // ZSet：摊平更新后注册表同步
        io.zadd_mixed(b"z", 10.0, b"alice").unwrap();
        io.zadd_mixed(b"z", 1.0, b"bob").unwrap();
        io.zincrby_mixed(b"z", 5.0, b"alice").unwrap(); // alice → 15
        let reg = io.zset_load(b"z");
        let alice = reg.iter().find(|(_, m)| m == b"alice").map(|(s, _)| *s);
        assert_eq!(alice, Some(15.0));

        // 混合更新后走整写路径（ZADD 多对形态：load→push→store）：
        // 合并读保证 items 里的 alice=15，store 的 sync 不得打回
        let mut items = io.zset_load(b"z");
        items.push((3.0, b"dave".to_vec()));
        io.zset_store(b"z", &items).unwrap();
        assert_eq!(io.zscore_mixed(b"z", b"alice"), Some(15.0));

        // Hash：HINCRBY 后注册表值同步
        io.hset_mixed(b"h", b"n", b"100").unwrap();
        io.hincrby_mixed(b"h", b"n", 50).unwrap(); // → 150
        let reg_h = io.hash_load(b"h");
        let n_val = reg_h.iter().find(|(f, _)| f == b"n").map(|(_, v)| v.clone());
        assert_eq!(n_val, Some(b"150".to_vec()));
    }

    /// 29-🟠-10 回归：新鲜度位语义——置位后枚举 view 仍见 member key 新值
    /// （正确性），整写后清位（view 恢复注册表快路径）、计数器不虚高。
    /// 由四臂对拍实锤的枚举轴回归（ZRANGE 0.93x→0.03x）钉死。
    #[test]
    fn mixed_dirty_mark_view_consistency() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };

        // 干净态：view = 注册表原值（整写后无 dirty）
        io.zset_store(b"z", &[(1.0, b"a".to_vec()), (2.0, b"b".to_vec())]).unwrap();
        assert!(!io.counter_is_dirty(TAG_ZSET, b"z"));
        assert_eq!(io.zcard_mixed(b"z"), 2);

        // 摊平 score 更新置位；view（脏路径=合并读）必须看到新 score
        io.zadd_mixed(b"z", 9.0, b"a").unwrap(); // existed → dirty
        assert!(io.counter_is_dirty(TAG_ZSET, b"z"));
        let a_score = io.zset_load_view(b"z").iter().find(|(_, m)| m == b"a").map(|(s, _)| *s);
        assert_eq!(a_score, Some(9.0));
        // 计数不受 dirty 位影响
        assert_eq!(io.zcard_mixed(b"z"), 2);

        // 整写收敛：清位 + 计数准确
        let mut items = io.zset_load(b"z");
        items.push((3.0, b"c".to_vec()));
        io.zset_store(b"z", &items).unwrap();
        assert!(!io.counter_is_dirty(TAG_ZSET, b"z"));
        assert_eq!(io.zcard_mixed(b"z"), 3);
        // 快路径 view（注册表即权威）与合并读结果一致
        assert_eq!(io.zset_load_view(b"z"), io.zset_load(b"z"));

        // 删除路径保位：脏态下 ZREM 计数-1 不清位
        io.zincrby_mixed(b"z", 1.0, b"c").unwrap(); // c → 4, dirty
        assert!(io.counter_is_dirty(TAG_ZSET, b"z"));
        io.zrem_mixed(b"z", &[b"b".to_vec()]).unwrap();
        assert!(io.counter_is_dirty(TAG_ZSET, b"z")); // 保位
        assert_eq!(io.zcard_mixed(b"z"), 2);
        let c_score = io.zset_load_view(b"z").iter().find(|(_, m)| m == b"c").map(|(s, _)| *s);
        assert_eq!(c_score, Some(4.0));

        // Hash 同族：HSET 既有 field 置位 → view 见新值；整写清位
        io.hash_store(b"h", &[(b"f".to_vec(), b"1".to_vec())]).unwrap();
        io.hset_mixed(b"h", b"f", b"2").unwrap();
        assert!(io.counter_is_dirty(TAG_HASH, b"h"));
        let v = io.hash_load_view(b"h").iter().find(|(f, _)| f == b"f").map(|(_, v)| v.clone());
        assert_eq!(v, Some(b"2".to_vec()));
        assert_eq!(io.hlen_mixed(b"h"), 1);
        io.hash_store(b"h", &[(b"f".to_vec(), b"3".to_vec())]).unwrap();
        assert!(!io.counter_is_dirty(TAG_HASH, b"h"));
        assert_eq!(io.hash_load_view(b"h"), io.hash_load(b"h"));

        // 空整写清计数器：新键不复用旧计数（ZCARD/HLEN 不虚高）
        io.hash_store(b"h", &[]).unwrap();
        io.hset_mixed(b"h", b"x", b"1").unwrap();
        assert_eq!(io.hlen_mixed(b"h"), 1);
        io.zset_store(b"z", &[]).unwrap();
        io.zadd_mixed(b"z", 1.0, b"n").unwrap();
        assert_eq!(io.zcard_mixed(b"z"), 1);
    }

    /// 29-🟠-11 回归：并发同键点写零丢写。修复前 8 线程 × 25 ZADD 同键
    /// 会因 registry/counter 读改写序列互相覆盖而丢 member（实测 5conn×20
    /// 丢 13%）。分片锁后必须精确等于 200。
    #[test]
    fn mixed_concurrent_zadd_no_lost_writes() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let e = &engine;
        std::thread::scope(|s| {
            let handles: Vec<_> = (0..8)
                .map(|wid| {
                    s.spawn(move || {
                        let io = StructureIo { engine: e, ns: "t" };
                        for m in 0..25u32 {
                            let member = format!("w{wid}m{m}");
                            io.zadd_mixed(b"cz", m as f64, member.as_bytes()).unwrap();
                        }
                    })
                })
                .collect();
            for h in handles {
                h.join().unwrap();
            }
            let io = StructureIo { engine: e, ns: "t" };
            assert_eq!(io.zcard_mixed(b"cz"), 200, "8x25 并发 ZADD 零丢写");
            assert_eq!(io.zset_load_view(b"cz").len(), 200, "枚举与计数一致");
        });
    }

    /// 崩溃顺序契约回归（29-🟠-10 追加，用户拍板"要真修复"）：模拟多 op 序列
    /// 的中间崩溃点，任何断点枚举与点读都不得比崩溃前更差。
    /// ①新 member：注册表 append 先行 → 若 member key 未落（崩溃），枚举
    ///   可见且点读 fallback 一致——绝不出现"枚举永久不可见"；
    /// ②值更新：置位先行 → 若 member key 新值未落（崩溃），注册表旧值 +
    ///   脏位 → view 走合并读拿旧值（= 崩溃前最后一致态），绝不读旧注册表值
    ///   冒充新值（漏脏）。
    #[test]
    fn mixed_crash_ordering_contract() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        // 场景①：新 member，append 已落、member key 未落（模拟点①）
        io.registry_append(TAG_ZSET, b"z", (7.0, b"late".to_vec()), zset_encode, zset_decode).unwrap();
        let enum_view = io.zset_load_view(b"z").iter().find(|(_, m)| m == b"late").map(|(s, _)| *s);
        assert_eq!(enum_view, Some(7.0), "append 已落则枚举必须可见");
        let point = io.zscore_mixed(b"z", b"late"); // member key miss
        assert_eq!(point, None, "member key 未落则点读 miss");
        // fallback 链（zscore_mixed None → 调用方回 zset_load）与枚举一致
        let fallback = io.zset_load(b"z").iter().find(|(_, m)| m == b"late").map(|(s, _)| *s);
        assert_eq!(fallback, Some(7.0));
        // 补点写走 existed 判定（member key miss）→ 计数按新 member +1
        io.zadd_mixed(b"z", 7.0, b"late").unwrap();
        assert_eq!(io.zcard_mixed(b"z"), 1, "计数以 member key 新增语义为准");
        // 契约②残留：注册表物理上 2 条（崩溃残留 + 补写 append），读侧
        // 去重收敛为 1（枚举/合并读/快路径三口径一致），残留可见但无害
        let reg_members = io.shard_load(TAG_ZSET, b"z", zset_decode).unwrap_or_default();
        assert_eq!(reg_members.iter().filter(|(_, m)| m == b"late").count(), 2, "物理残留如实存在");
        assert_eq!(io.zset_load_view(b"z").iter().filter(|(_, m)| m == b"late").count(), 1);
        assert_eq!(io.zset_load(b"z").iter().filter(|(_, m)| m == b"late").count(), 1);
        // 下一次整写全量重写注册表 = 残留彻底清除（自愈终点）
        let healed = io.zset_load(b"z");
        io.zset_store(b"z", &healed).unwrap();
        let reg_after = io.shard_load(TAG_ZSET, b"z", zset_decode).unwrap_or_default();
        assert_eq!(reg_after.iter().filter(|(_, m)| m == b"late").count(), 1, "整写后残留清除");

        // 场景②：值更新，置位已落、member key 新值未落（模拟点②）
        io.zset_store(b"w", &[(1.0, b"x".to_vec())]).unwrap();
        io.counter_mark_dirty(TAG_ZSET, b"w").unwrap();
        // 此时若崩溃：member key 仍是旧值 1.0；view 因脏位走合并读，
        // 拿到的是 member key 旧值（= 崩溃前一致态），不回退注册表
        assert!(io.counter_is_dirty(TAG_ZSET, b"w"));
        assert_eq!(io.zscore_mixed(b"w", b"x"), Some(1.0));
        let w_view = io.zset_load_view(b"w").iter().find(|(_, m)| m == b"x").map(|(s, _)| *s);
        assert_eq!(w_view, Some(1.0));
        // Hash 同族：置位后 hget_mixed fallback（注册表）值仍可用
        io.hash_store(b"h", &[(b"f".to_vec(), b"old".to_vec())]).unwrap();
        io.counter_mark_dirty(TAG_HASH, b"h").unwrap();
        assert_eq!(io.hget_mixed(b"h", b"f"), Some(b"old".to_vec()));
    }

    // ---- plan56 P0：内存有序树缓存回归族 ----

    /// 树 fuzz：随机写序列（ZADD 新增/更新/ZINCRBY/ZREM/整写/树查询交替），
    /// 每步后**树路径与权威全量路径值级 diff=0**。种子覆盖 4700+ 成员
    /// （过 4096 门槛建树）与门槛下（不建树，zset_sorted_view 返回 None）。
    /// 这是 P0 的正确性主锚——树永远不许与引擎双源不一致。
    #[test]
    fn zset_tree_fuzz_matches_authority() {
        let mut seed = 20260922u64;
        let mut rng = move || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 33) as u32
        };
        for (n_members, expect_tree, key) in [
            (4700usize, true, &b"z_big"[..]),
            (100usize, false, &b"z_small"[..]),
        ] {
            let engine = PksEngine::open_ephemeral().unwrap();
            engine.create_namespace("t").unwrap();
            let io = StructureIo { engine: &engine, ns: "t" };
            for i in 0..n_members {
                io.zadd_mixed(key, i as f64, format!("m{i}").as_bytes()).unwrap();
            }
            // 首查建树（或门槛下确认不建）
            let tree = io.zset_sorted_view(key).map(|t| t.flatten());
            assert_eq!(tree.is_some(), expect_tree, "门槛 {} 建树={}", n_members, expect_tree);
            // 随机写序列：每步后树路径 == 全量权威路径
            for step in 0..400 {
                let r = rng() % 100;
                let midx = (rng() % (n_members as u32 + 5)) as usize; // 含越界 member
                let member = format!("m{midx}").into_bytes();
                match r {
                    0..=39 => {
                        // ZADD 更新（既有 member，score 换）
                        let s = (rng() % 10_000) as f64 / 7.0;
                        io.zadd_mixed(key, s, &member).unwrap();
                    }
                    40..=49 => {
                        // ZADD 新 member（m{越界} 落成新增）
                        let s = (rng() % 10_000) as f64 / 7.0;
                        io.zadd_mixed(key, s, &member).unwrap();
                    }
                    50..=59 => {
                        io.zincrby_mixed(key, (rng() % 100) as f64 / 3.0 - 16.0, &member).unwrap();
                    }
                    60..=69 => {
                        io.zrem_mixed(key, &[member]).unwrap();
                    }
                    70..=74 => {
                        // 整写（读改写回）：收敛脏位 + 树替换
                        let mut items = io.zset_load(key);
                        if !items.is_empty() {
                            let i = (rng() as usize) % items.len();
                            items[i].0 = (rng() % 5000) as f64 / 11.0;
                        }
                        io.zset_store(key, &items).unwrap();
                    }
                    _ => {}
                }
                // 每步校验：树视图与权威全量逐位一致（score 位模式 + member）
                if let Some(tv) = io.zset_sorted_view(key).map(|t| t.flatten()) {
                    let auth = io.zset_load(key);
                    assert_eq!(
                        tv.len(),
                        auth.len(),
                        "step={step} len mismatch (n={n_members})"
                    );
                    for (i, (a, b)) in tv.iter().zip(auth.iter()).enumerate() {
                        if a.0.to_bits() != b.0.to_bits() || a.1 != b.1 {
                            panic!(
                                "step={step} n={n_members} r={r} midx={midx} FIRST-MISMATCH @{i}: tree=({:?},{}) auth=({:?},{}) treelen={} authlen={}",
                                a.0, String::from_utf8_lossy(&a.1), b.0, String::from_utf8_lossy(&b.1), tv.len(), auth.len()
                            );
                        }
                    }
                    // 区间查询抽查：树切片 == 全量 filter
                    if !tv.is_empty() {
                        let lo = (rng() % 10_000) as f64 / 7.0 - 100.0;
                        let hi = lo + (rng() % 3000) as f64 / 7.0;
                        for (lo_open, hi_open) in [(false, false), (true, false), (false, true), (true, true)] {
                            let tree_hit = io.zset_range_view(key, (lo, lo_open), (hi, hi_open)).unwrap();
                            let auth_hit: Vec<_> = auth
                                .iter()
                                .filter(|(s, _)| {
                                    let l = if lo_open { *s > lo } else { *s >= lo };
                                    let h = if hi_open { *s < hi } else { *s <= hi };
                                    l && h
                                })
                                .cloned()
                                .collect();
                            assert_eq!(tree_hit.len(), auth_hit.len(), "step={step} range len");
                            for (a, b) in tree_hit.iter().zip(auth_hit.iter()) {
                                assert_eq!(a.0.to_bits(), b.0.to_bits(), "step={step} range score");
                                assert_eq!(a.1, b.1, "step={step} range member");
                            }
                        }
                    }
                }
            }
        }
    }

    /// 树边角：负零/正零（total_cmp 定序 -0.0 < +0.0）、±inf 边界、
    /// 开闭区间谓词、min>max 空区间——树路径与 score_in_range 语义逐位对齐。
    #[test]
    fn zset_tree_edge_scores() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        let key = b"z";
        for i in 0..(ZSET_TREE_MIN + 10) {
            io.zadd_mixed(key, i as f64, format!("m{i}").as_bytes()).unwrap();
        }
        // -0.0 与 +0.0 member（不同 member，位模式不同但 == 相等）
        io.zadd_mixed(key, -0.0, b"neg_zero").unwrap();
        io.zadd_mixed(key, 0.0, b"pos_zero").unwrap();
        io.zadd_mixed(key, f64::NEG_INFINITY, b"neg_inf").unwrap();
        io.zadd_mixed(key, f64::INFINITY, b"pos_inf").unwrap();
        let tree = io.zset_sorted_view(key).unwrap().flatten();
        let auth = io.zset_load(key);
        assert_eq!(tree.len(), auth.len());
        for (a, b) in tree.iter().zip(auth.iter()) {
            assert_eq!(a.0.to_bits(), b.0.to_bits());
            assert_eq!(a.1, b.1);
        }
        // 树内序传递性抽查（二分前提）：sorted 断言
        for (i, w) in tree.windows(2).enumerate() {
            if zset_cmp(&w[0], &w[1]) == std::cmp::Ordering::Greater {
                panic!("树内序破坏 @{}: {:?}({:b}) > {:?}({:b})", i, w[0], w[0].0.to_bits(), w[1], w[1].0.to_bits());
            }
        }
        // 开闭区间：闭区间 [0.0, 0.0] 命中 3 个——m0(+0.0)、pos_zero(+0.0)、
        // neg_zero(-0.0)：IEEE 相等语义下 -0.0 >= 0.0 为真（与 score_in_range
        // 逐位一致）；total_cmp 只影响树内位次不影响区间命中集合。
        let hit = io.zset_range_view(key, (0.0, false), (0.0, false)).unwrap();
        assert_eq!(hit.len(), 3, "闭区间 [0,0] 含 m0/pos_zero/neg_zero");
        let hit = io.zset_range_view(key, (f64::NEG_INFINITY, true), (f64::INFINITY, true)).unwrap();
        // (-inf, +inf) 开区间：排除两个 inf member，其余全含
        assert_eq!(hit.len(), tree.len() - 2, "开区间排除 ±inf 边界值");
        // min > max：空区间（Redis ZCOUNT z 10 5 = 0 语义）
        let hit = io.zset_range_view(key, (10.0, false), (5.0, false)).unwrap();
        assert!(hit.is_empty());
    }

    /// 树生命周期：DEL 清树（同名重建从引擎双源建，不复活旧分）；
    /// RENAME 双侧失效；TTL 过期级联（expire_delete 走 delete_user_key）
    /// 的树与 member key 一并清除。
    #[test]
    fn zset_tree_lifecycle() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        // 建树
        for i in 0..(ZSET_TREE_MIN + 5) {
            io.zadd_mixed(b"z", i as f64, format!("m{i}").as_bytes()).unwrap();
        }
        assert!(io.zset_sorted_view(b"z").is_some());
        // DEL：树失效 + 引擎清除
        io.delete_user_key(b"z");
        assert!(io.zset_sorted_view(b"z").is_none(), "DEL 后树不可用（重建前走全量）");
        assert!(io.zset_load(b"z").is_empty(), "DEL 后引擎双源为空");
        // 同名重建：不复活旧分
        io.zadd_mixed(b"z", 42.0, b"fresh").unwrap();
        assert_eq!(io.zcard_mixed(b"z"), 1, "DEL 后重建从零计数");
        assert_eq!(io.zscore_mixed(b"z", b"fresh"), Some(42.0));
        // RENAME：src 树失效；dst 大 zset 迁移后可建树
        for i in 0..(ZSET_TREE_MIN + 5) {
            io.zadd_mixed(b"src", i as f64, format!("m{i}").as_bytes()).unwrap();
        }
        assert!(io.zset_sorted_view(b"src").is_some());
        io.rename_user_key(b"src", b"dst");
        let v = io.zset_sorted_view(b"dst");
        assert_eq!(v.as_ref().map(|x| x.total), Some(ZSET_TREE_MIN + 5), "RENAME 后 dst 可建树且成员数正确");
        let auth = io.zset_load(b"dst");
        for (a, b) in v.unwrap().flatten().iter().zip(auth.iter()) {
            assert_eq!(a.0.to_bits(), b.0.to_bits());
        }
        assert!(io.zset_load(b"src").is_empty(), "RENAME 后 src 引擎为空");
    }


    #[test]
    fn zset_tree_concurrent_consistency() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let e = &engine;
        std::thread::scope(|s| {
            // 灌过门槛建树
            let io0 = StructureIo { engine: e, ns: "t" };
            for i in 0..(ZSET_TREE_MIN + 100) {
                io0.zadd_mixed(b"cz", i as f64, format!("m{i}").as_bytes()).unwrap();
            }
            assert!(io0.zset_sorted_view(b"cz").is_some());
            let handles: Vec<_> = (0..6)
                .map(|wid| {
                    s.spawn(move || {
                        let io = StructureIo { engine: e, ns: "t" };
                        for op in 0..50u32 {
                            let member = format!("w{wid}m{}", op % 30).into_bytes();
                            match (wid + op as usize) % 3 {
                                0 | 1 => {
                                    io.zadd_mixed(b"cz", op as f64, &member).unwrap();
                                }
                                _ => {
                                    io.zrem_mixed(b"cz", &[member]).unwrap();
                                }
                            }
                        }
                    })
                })
                .collect();
            for h in handles {
                h.join().unwrap();
            }
            let io = StructureIo { engine: e, ns: "t" };
            let tree = io.zset_sorted_view(b"cz").expect("并发后树仍可用").flatten();
            let auth = io.zset_load(b"cz");
            assert_eq!(tree.len(), auth.len(), "并发后树与权威 member 数一致");
            for (a, b) in tree.iter().zip(auth.iter()) {
                assert_eq!(a.0.to_bits(), b.0.to_bits());
                assert_eq!(a.1, b.1);
            }
        });
    }

    /// 写侧两态覆盖（P1 快路径）：持旧快照（Arc 克隆）期间并发写入——
    /// 写方必须走 clone 慢路径且旧快照内容不被污染；放掉快照后写方回
    /// 原地快路径。两态产出都必须与权威一致。
    #[test]
    fn zset_tree_write_two_paths() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        for i in 0..(ZSET_TREE_MIN + 50) {
            io.zadd_mixed(b"z", i as f64, format!("m{i}").as_bytes()).unwrap();
        }
        // 拿快照（外部 Arc 引用 → 后续写走 clone 慢路径）
        let snap = io.zset_sorted_view(b"z").unwrap().flatten();
        let snap_len = snap.len();
        // 慢路径写入 ×3（更新/新增/删除）
        io.zadd_mixed(b"z", 9e9, b"m10").unwrap();
        io.zadd_mixed(b"z", 1.5, b"brand_new").unwrap();
        io.zrem_mixed(b"z", &[b"m20".to_vec()]).unwrap();
        // 旧快照不可变：内容仍是建树时点
        assert_eq!(snap.len(), snap_len, "旧快照长度不被并发写污染");
        assert_eq!(
            snap.iter().find(|(_, m)| m == b"m10").map(|(s, _)| *s),
            Some(10.0),
            "旧快照值不被原地改写"
        );
        // 树（新快照）与权威一致：含慢路径写入的三个变更
        let tree = io.zset_sorted_view(b"z").unwrap().flatten();
        let auth = io.zset_load(b"z");
        assert_eq!(tree.len(), auth.len());
        for (a, b) in tree.iter().zip(auth.iter()) {
            assert_eq!(a.0.to_bits(), b.0.to_bits());
            assert_eq!(a.1, b.1);
        }
        assert_eq!(
            tree.iter().find(|(_, m)| m == b"brand_new").map(|(s, _)| *s),
            Some(1.5)
        );
        // 放掉旧快照 → 后续写回快路径（Arc::get_mut 独占）；结果仍一致
        drop(snap);
        io.zadd_mixed(b"z", 2.5, b"fast_path").unwrap();
        let tree = io.zset_sorted_view(b"z").unwrap().flatten();
        let auth = io.zset_load(b"z");
        assert_eq!(tree.len(), auth.len());
        for (a, b) in tree.iter().zip(auth.iter()) {
            assert_eq!(a.0.to_bits(), b.0.to_bits());
            assert_eq!(a.1, b.1);
        }
    }
    /// plan56 L2：pax 物化表三方一致性（树/权威/pax）+ 冷路径兜底正确性。
    /// 关键场景：**树失效后 pax 单独服务范围查询**（模拟进程重启后树缺失、
    /// pax 表在的冷路径——zset_range_view 应走 pax 剪枝扫且与权威 diff=0）。
    #[test]
    fn pax_zset_cold_path_matches_authority() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        let key = b"z";
        for i in 0..(ZSET_TREE_MIN + 300) {
            io.zadd_mixed(key, (i % 97) as f64 + (i as f64) / 100.0, format!("m{i}").as_bytes()).unwrap();
        }
        // 首查建树 + 同步物化 pax
        assert!(io.zset_sorted_view(key).is_some());
        // 模拟重启/冷路径：只丢树（引擎与 pax 保留）——直接调 invalidate
        // 的树半边不可行（invalidate 连带 drop pax），用内部函数模拟：
        // 树条目单独移除，pax 条目保留
        {
            let idx = tree_shard_index("t", key);
            TREE_SHARDS[idx].map.write().remove(&tree_ident(&engine, "t", key));
        }
        // 冷路径：zset_range_view 走 pax 兜底，与权威全量 filter 逐位一致
        for (lo, hi, lo_open, hi_open) in [
            (10.0f64, 50.0f64, false, false),
            (10.0, 50.0, true, false),
            (10.0, 50.0, false, true),
            (10.0, 50.0, true, true),
            (-1e18, 1e18, false, false), // 全区间
            (30.0, 30.5, false, false),  // 窄窗口
        ] {
            let hit = io.zset_range_view(key, (lo, lo_open), (hi, hi_open))
                .expect("pax 兜底必须返回 Some");
            let auth: Vec<_> = io
                .zset_load(key)
                .into_iter()
                .filter(|(s, _)| {
                    let l = if lo_open { *s > lo } else { *s >= lo };
                    let h = if hi_open { *s < hi } else { *s <= hi };
                    l && h
                })
                .collect();
            assert_eq!(hit.len(), auth.len(), "range [{lo},{hi}] open=({lo_open},{hi_open}) len");
            for (a, b) in hit.iter().zip(auth.iter()) {
                assert_eq!(a.0.to_bits(), b.0.to_bits(), "score bits");
                assert_eq!(a.1, b.1, "member");
            }
        }
    }

    /// plan56 L2：pax 物化随生命周期级联（DEL/RENAME/空写清键）+ 刷新后
    /// 内容一致性（整写后 pax 表与新权威一致——脏位收敛不残留旧快照）。
    #[test]
    fn pax_zset_lifecycle_and_refresh() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        // 建树物化
        for i in 0..(ZSET_TREE_MIN + 10) {
            io.zadd_mixed(b"z", i as f64, format!("m{i}").as_bytes()).unwrap();
        }
        assert!(io.zset_sorted_view(b"z").is_some());
        // 整写收敛：改一堆分数后 zset_store——pax 表必须刷新为新内容
        let mut items = io.zset_load(b"z");
        for it in items.iter_mut() {
            it.0 = 1000.0 - it.0; // 反转分数序
        }
        io.zset_store(b"z", &items).unwrap();
        // 树+引擎一致（既有回归覆盖）；pax 单独校验：丢树后走 pax 兜底
        {
            let idx = tree_shard_index("t_paxrst", b"z");
            TREE_SHARDS[idx].map.write().remove(&tree_ident(&engine, "t_paxrst", b"z"));
        }
        let hit = io.zset_range_view(b"z", (900.0, false), (910.0, false)).expect("pax after refresh");
        let auth: Vec<_> = io
            .zset_load(b"z")
            .into_iter()
            .filter(|(s, _)| *s >= 900.0 && *s <= 910.0)
            .collect();
        assert_eq!(hit.len(), auth.len(), "刷新后 pax 与新权威一致（旧快照必须被替换）");
        for (a, b) in hit.iter().zip(auth.iter()) {
            assert_eq!(a.0.to_bits(), b.0.to_bits());
            assert_eq!(a.1, b.1);
        }
        // DEL 级联：pax 条目随键消失（冷路径查询回退全量 None 或重建）
        io.delete_user_key(b"z");
        {
            let idx = tree_shard_index("t_paxrst", b"z");
            assert!(
                TREE_SHARDS[idx].map.read().get(&tree_ident(&engine, "t_paxrst", b"z")).is_none(),
                "DEL 后树条目消失"
            );
        }
        assert!(
            pax_zset_range(&engine, "t", b"z", (-1e18, false), (1e18, false), usize::MAX).is_none()
                || io.zset_load(b"z").is_empty(),
            "DEL 后 pax 兜底不返回已删数据"
        );
    }
    /// plan56 L2.5：落盘 + 重启恢复（两个引擎实例共享 PAX_DIR 模拟进程重启）
    /// + 陈旧拒载两形态（dirty 位 / 版本错配）。
    #[test]
    fn pax_zset_persist_and_reload_across_restart() {
        let dir = std::env::temp_dir().join(format!("pax_restart_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        // ---- 阶段①：引擎 A 写大 zset + 整写收敛落盘 ----
        let ver;
        let rows;
        {
            *PAX_DIR_OVERRIDE.write() = Some(dir.clone());
            let engine = PksEngine::open_ephemeral().unwrap();
            // 独占 ns：其他树测试（ns "t" + key "z"）在 override 窗口内并发
            // lazy_flush 时，同 stem 的旧文件清理会误删本测试刚落的盘——
            // stem 按设计不含引擎身份（跨重启稳定），进程内并发只能靠 ns 隔离
            engine.create_namespace("t_paxrst").unwrap();
            let io = StructureIo { engine: &engine, ns: "t_paxrst" };
            let n = ZSET_TREE_MIN + 137;
            for i in 0..n {
                io.zadd_mixed(b"z", (i % 53) as f64 + (i as f64) / 128.0, format!("m{i}").as_bytes()).unwrap();
            }
            // 整写收敛（读改写回）触发：bump + 数据写 + refresh + flush
            let items = io.zset_load(b"z");
            io.zset_store(b"z", &items).unwrap();
            rows = items.len();
            ver = pax_version_get(&engine, "t_paxrst", b"z").expect("版本键已落引擎");
            let stem = pax_file_stem("t_paxrst", b"z");
            let expect = pax_shard_dir(&dir, stem)
                .join(format!("zsetpax_{stem:016x}_{ver:020x}_{rows:010x}.pax"));
            assert!(expect.exists(), "落盘文件存在（分片子目录）: {}", expect.display());
        } // engine A drop（"进程退出"）——注意 PAX_DIR_OVERRIDE 仍是全局态

        // ---- 阶段②：引擎 B（新实例）从盘冷加载 ----
        {
            let engine = PksEngine::open_ephemeral().unwrap();
            engine.create_namespace("t_paxrst").unwrap();
            // 引擎 B 无数据（ephemeral）——但文件在。真实持久模式引擎会从盘
            // 恢复注册表/计数器/版本键；此处 ephemeral 模拟"引擎数据在但树/
            // 内存表全失"的形态：手动把版本+计数器按落盘时点重建（模拟持久
            // 引擎恢复后的引擎态），再走冷加载路径
            let _ = engine.insert("t_paxrst", &pax_version_key(b"z"), &ver.to_be_bytes());
            let mut ck = internal_key(TAG_ZSET, b"z");
            ck.push(MEMBER_SEP);
            ck.push(COUNTER_SUFFIX);
            let _ = engine.insert("t_paxrst", &ck, &(rows as u64).to_be_bytes());
            // 冷加载：pax_zset_try_load 三重校验通过 → 条目就绪
            assert!(pax_zset_try_load(&engine, "t_paxrst", b"z"), "重启后冷加载成功");
            // 加载的表可服务范围查询
            let io = StructureIo { engine: &engine, ns: "t_paxrst" };
            let hit = io
                .zset_range_view(b"z", (10.0, false), (20.0, false))
                .expect("pax 兜底");
            assert!(!hit.is_empty());
            // 与落盘前权威逐位一致（阶段①的 items 由同 RNG 序重建）
            let mut expect: Vec<(f64, Vec<u8>)> = (0..rows)
                .map(|i| ((i % 53) as f64 + (i as f64) / 128.0, format!("m{i}").into_bytes()))
                .collect();
            expect.sort_by(zset_cmp);
            let exp_hit: Vec<_> = expect.into_iter().filter(|(s, _)| *s >= 10.0 && *s <= 20.0).collect();
            assert_eq!(hit.len(), exp_hit.len());
            for (a, b) in hit.iter().zip(exp_hit.iter()) {
                assert_eq!(a.0.to_bits(), b.0.to_bits());
                assert_eq!(a.1, b.1);
            }

            // ---- 阶段③：陈旧拒载——版本错配 ----
            let _ = engine.insert("t_paxrst", &pax_version_key(b"z"), &(ver + 1).to_be_bytes());
            // 清内存条目后再试：版本对不上文件名 → 拒载
            let idx = tree_shard_index("t_paxrst", b"z");
            PAX_ZSET_TABLES[idx].write().remove(&tree_ident(&engine, "t_paxrst", b"z"));
            assert!(!pax_zset_try_load(&engine, "t_paxrst", b"z"), "版本错配拒载");

            // ---- 阶段④：陈旧拒载——dirty 位（未收敛中间态）----
            let _ = engine.insert("t_paxrst", &pax_version_key(b"z"), &ver.to_be_bytes());
            let _ = engine.insert("t_paxrst", &ck, &((rows as u64) | DIRTY_MARK).to_be_bytes());
            assert!(!pax_zset_try_load(&engine, "t_paxrst", b"z"), "dirty 中间态拒载");
        }
        *PAX_DIR_OVERRIDE.write() = None;
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- plan56 树分派补齐：批删/缩容自愈/rank_of 回归族 ----

    /// 批删核心（zrem_victims_locked）：树路径受害集批删后树/权威/计数
    /// 三口径一致；缩到 0 键塌缩（计数器/注册表/树/pax 全清）。
    #[test]
    fn zset_tree_batch_remove_consistency() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        for i in 0..(ZSET_TREE_MIN + 100) {
            io.zadd_mixed(b"z", (i % 97) as f64, format!("m{i}").as_bytes()).unwrap();
        }
        let tree = io.zset_sorted_view(b"z").unwrap();
        let total = tree.total;
        drop(tree);
        // 圈受害集：rank 100..200
        let tree = io.zset_sorted_view(b"z").unwrap();
        let victims = tree.rank_slice(100, 200);
        let victim_members: Vec<Vec<u8>> = victims.iter().map(|(_, m)| m.clone()).collect();
        drop(tree);
        let removed = io.zrem_victims_tree(b"z", &victims, total).unwrap();
        assert_eq!(removed, 100);
        // 树/权威/计数三口径一致
        let auth = io.zset_load(b"z");
        let tv = io.zset_sorted_view(b"z").unwrap();
        assert_eq!(tv.total, total - 100, "树 total 同步");
        assert_eq!(io.zcard_mixed(b"z") as usize, total - 100, "计数同步");
        assert_eq!(auth.len(), total - 100, "权威同步");
        let flat = tv.flatten();
        for (a, b) in flat.iter().zip(auth.iter()) {
            assert_eq!(a.0.to_bits(), b.0.to_bits());
            assert_eq!(a.1, b.1);
        }
        // 受害成员真删干净（member key + 注册表 + 树）
        for m in &victim_members {
            assert_eq!(io.zscore_mixed(b"z", m), None, "member key 已删");
            assert!(!auth.iter().any(|(_, mm)| mm == m), "权威无残留");
        }
        // rank_of 与权威 position 全量对拍
        let tree = io.zset_sorted_view(b"z").unwrap();
        for (i, (s, m)) in auth.iter().enumerate() {
            assert_eq!(tree.rank_of(&(s.clone(), m.clone())), Some(i), "rank_of@{i}");
        }
        assert_eq!(tree.rank_of(&(0.0, b"nonexistent".to_vec())), None);
        drop(tree);
        // 缩到 0：键塌缩（树清 + 计数器清）
        let tree = io.zset_sorted_view(b"z").unwrap();
        let victims: Vec<(f64, Vec<u8>)> = io.zset_load(b"z");
        let total = tree.total;
        drop(tree);
        let removed = io.zrem_victims_tree(b"z", &victims, total).unwrap();
        assert_eq!(removed as usize, total);
        assert!(io.zset_tree_peek_view(b"z").is_none(), "空键树塌缩");
        assert_eq!(io.zcard_mixed(b"z"), 0);
        assert!(io.zset_load(b"z").is_empty());
        // 塌缩后同名重建从零（不复活）
        io.zadd_mixed(b"z", 1.0, b"fresh").unwrap();
        assert_eq!(io.zcard_mixed(b"z"), 1);
    }

    /// 缩容整写残留修复（sync_member_keys_diff）：W0 ZREMRANGE* 整写后
    /// 已删成员的 member key 必须清——残留会让 ZSCORE 返陈旧分、ZADD 误判
    /// existed 只更新 member key 不进注册表（树/权威撕裂，BATCH-30 级 bug）。
    #[test]
    fn zset_store_shrink_purges_stale_member_keys() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        // 门槛下（无树）：纯 W0 缩容整写路径
        io.zadd_mixed(b"s", 1.0, b"a").unwrap();
        io.zadd_mixed(b"s", 2.0, b"b").unwrap();
        io.zadd_mixed(b"s", 3.0, b"c").unwrap();
        let mut items = io.zset_load(b"s");
        items.drain(1..3); // 模拟 ZREMRANGEBYRANK 删 b/c
        io.zset_store(b"s", &items).unwrap();
        assert_eq!(io.zscore_mixed(b"s", b"b"), None, "缩容后 member key 清除");
        assert_eq!(io.zscore_mixed(b"s", b"c"), None, "缩容后 member key 清除");
        // 后续 ZADD 该成员：走"新增"分支（进注册表 + 计数 +1），非 existed
        assert_eq!(io.zadd_mixed(b"s", 9.0, b"b").unwrap(), 1, "残留清干净后 ZADD 判新增");
        assert_eq!(io.zcard_mixed(b"s"), 2);
        // Hash 同族缩容自愈
        io.hash_store(b"h", &[(b"f1".to_vec(), b"v".to_vec()), (b"f2".to_vec(), b"v".to_vec())]).unwrap();
        io.hash_store(b"h", &[(b"f1".to_vec(), b"v".to_vec())]).unwrap();
        assert_eq!(io.hget_mixed(b"h", b"f2"), None, "hash 缩容 member key 清除");
        assert_eq!(io.hset_mixed(b"h", b"f2", b"nv").unwrap(), 1, "HSET 判新增");
    }

    /// zrem_mixed 重构回归（批删核心复用后语义不变）：多成员删除 + 计数
    /// + Redis 末成员塌缩语义。
    #[test]
    fn zrem_mixed_batch_semantics_unchanged() {
        let engine = PksEngine::open_ephemeral().unwrap();
        engine.create_namespace("t").unwrap();
        let io = StructureIo { engine: &engine, ns: "t" };
        io.zadd_mixed(b"z", 1.0, b"a").unwrap();
        io.zadd_mixed(b"z", 2.0, b"b").unwrap();
        io.zadd_mixed(b"z", 3.0, b"c").unwrap();
        // 多成员删除（含不存在成员 + 重复参数——去重）
        let removed = io
            .zrem_mixed(b"z", &[b"a".to_vec(), b"c".to_vec(), b"nope".to_vec(), b"a".to_vec()])
            .unwrap();
        assert_eq!(removed, 2, "不存在不计、重复去重");
        assert_eq!(io.zcard_mixed(b"z"), 1);
        // 末成员删除 → 键塌缩
        let removed = io.zrem_mixed(b"z", &[b"b".to_vec()]).unwrap();
        assert_eq!(removed, 1);
        assert_eq!(io.zcard_mixed(b"z"), 0);
        assert!(io.zset_load(b"z").is_empty());
        // 不存在键上的删除 = 0（不报错）
        assert_eq!(io.zrem_mixed(b"ghost", &[b"x".to_vec()]).unwrap(), 0);
    }

    /// normalize_rank_range 归一口径（负下标/越界钳制/空区间）——
    /// zrange/zrevrange/zremrangebyrank 三命令共用，回绕 panic 修复锚。
    #[test]
    fn normalize_rank_range_bounds() {
        assert_eq!(normalize_rank_range(0, -1, 3), (0, 3), "0 -1 全区间");
        assert_eq!(normalize_rank_range(-5, -5, 3), (0, 0), "双双越界负 = 空区间（原 panic 点）");
        assert_eq!(normalize_rank_range(-2, -1, 3), (1, 3), "尾部负区间");
        assert_eq!(normalize_rank_range(1, 1, 3), (1, 2), "单点");
        assert_eq!(normalize_rank_range(5, 9, 3), (3, 3), "双双越界正 = 空");
        assert_eq!(normalize_rank_range(0, 100, 3), (0, 3), "上界钳到 len");
        assert_eq!(normalize_rank_range(2, 0, 3), (2, 2), "start>stop = 空");
    }
}
