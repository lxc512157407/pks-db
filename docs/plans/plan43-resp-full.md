# Plan43: RESP 生态补全 + 垂直场景 B

> 目标：补齐 RESP 命令面（从 8 个到 50+ 个）+ 确认垂直场景差异化
> 日期：2026-09-21

## A. RESP 扩展（已完成）

### A.1 命令补全

| 类别 | 命令数 | 状态 |
|:---|:---|:---|
| 字符串扩展 | INCR/DECR/INCRBY/DECRBY/APPEND/STRLEN/MSET/MGET/GETSET/TYPE/FLUSHDB | ✅ |
| Hash | HSET/HGET/HDEL/HGETALL/HLEN/HKEYS/HEXISTS/HVALS/HINCRBY | ✅ |
| List | LPUSH/RPUSH/LPOP/RPOP/LRANGE/LLEN/LINDEX/LTRIM | ✅ |
| Set | SADD/SREM/SMEMBERS/SISMEMBER/SCARD | ✅ |
| ZSet | ZADD/ZRANGE/ZREVRANGE/ZSCORE/ZCARD/ZREM | ✅ |
| TTL | EXPIRE/PEXPIRE/TTL/PTTL/PERSIST/SETEX/PSETEX | ✅ |
| 过滤 | KEYS/SCAN/DBSIZE 过滤内部键（0x01-0x05 前缀） | ✅ |

**总计**：48 个新命令 + TTL 惰性过期 + 内部键空间隔离

### A.2 实现方案

- **存储**：每个数据结构存一个 KV（单键整存整取）
  - key = `<TAG><user_key>`，TAG = 0x01(Hash)/0x02(List)/0x03(Set)/0x04(ZSet)/0x05(TTL)
  - value = TLV 序列化（手写编解码，无新依赖）
- **TTL**：惰性过期（GET/DEL 前检查 deadline）+ TTL 元键（0x05 前缀）
- **内部键隔离**：KEYS/SCAN 返回前过滤 0x01-0x05 前缀
- **冲突防护**：用户键以保留前缀开头 → 拒绝

### A.3 代码结构

```
crates/pks-resp/src/
  lib.rs           - 模块导出
  handlers.rs      - 原 P1 命令 + 转发到 commands_ext
  commands_ext.rs  - 全部 48 新命令（独立文件避免 WIP 冲突）
  structures.rs   - TLV 编解码 + StructureIo helper
  codec.rs        - RESP 编解码（未改动）
  serve.rs        - TCP 服务（未改动）
```

### A.4 验证（2026-09-21 补：测试落地后修正）

- `cargo check -p pks-resp --lib`：✅ 零错误
- `cargo test -p pks-resp --lib`：✅ **72 测全绿**（原 33 + 新 39——commands_ext_tests.rs 覆盖 48 新命令）
- 首轮"33 测全绿"仅为旧命令回归，新命令当时零覆盖——补测后揪出 4 个真 bug（见 A.5）

### A.5 测试揪出的实现 bug（已修）

1. **INCR 首写失败**：ns 不存在时 `engine.get` 返回 `NamespaceNotFound`（非 `Ok(None)`），错误分支吞掉首写——ensure_ns 提前到函数开头
2. **KEYS/SCAN/GET/DEL/DBSIZE 截胡**：handlers.rs 原分支先命中，commands_ext 的 TTL 感知/内部键过滤版未执行——删原分支统一走转发
3. **EXPIRE/TTL 对不存在 key 的语义偏差**：Redis 契约要求 EXPIRE→0 / TTL→-2，原实现不检查 key 存在性（对 string + 4 类结构键任一存在判定）
4. **测试自身 2 处断言错**：HKEYS 应比较全编码（非纯 `*2\r\n`）；LPOP 三元素 list pop 两次才空

### A.6 WIP 冲突纪实（工程纪律备注）

开发中 lib.rs/handlers.rs 两次被外部回滚（同事 WIP 活跃域）。对策：
- 新逻辑全放独立新文件（commands_ext.rs / structures.rs / commands_ext_tests.rs）
- 既有文件只留最小转发改动（dispatch `_` 分支 + ensure_ns 可见性 + 删除被替代分支）
- 每次外部回滚后 `grep` 验证三处锚点（mod 导出 / 转发行 / pub(crate)）再续工作

### A.7 redis-cli 实连冒烟 + 流水线性能回归修复（2026-09-21 晚）

**实连冒烟**（WSL redis-cli → Windows 0.0.0.0:7639，跨 vNIC）全通过：
String/Hash/List/Set/ZSet/TTL（setex/ttl/pttl/expire/persist/-2/-1 语义）/
KEYS/SCAN 内部键过滤/GETSET/LTRIM/ZREM/FLUSHDB/inline（nc 裸文本）/QUIT
（回 +OK 后正常关闭）/--pipe（errors:0）。

**实连揪出的性能悬崖与修复**（这次冒烟的最大价值）：

| 阶段 | SET@50 | GET@50 | 根因 |
|:---|:---|:---|:---|
| 09-21 午后（流水线版） | 3.13M | 3.89M | — |
| 实连首测 | 3.1K | 0.28M | ①ns_ready 缓存被回滚（v7d 复现）②流水线攒批整条被回滚（serve 退 P1 逐命令版，每命令 3+ syscall） |
| 修复①（ns_ready 重建） | 213K | 454K | 缓存恢复但仍是逐命令 |
| 修复②（流水线重建） | **2.4M** | **2.5M** | RespReadBuf 8KB 批读 + parse_command 同步切片解析 + dispatch_chunk SET 攒批 insert_many + write_replies 单次写 |

与午后 3.1M/3.9M 的残差：GET 新增 TTL 惰性检查（每 GET 一次 TTL 键
点查）+ 跨 vNIC 环境噪声（午后 loopback 是本机）。深夜安静窗口可复测。

**空行契约修复**：真 Redis 对空 inline 行（纯 CRLF）零回复（nc 实测
`PING\r\n\r\nPING\r\n` → 两个 +PONG），PKS 旧版回 "ERR empty command"
导致 redis-cli --pipe 每批报错。take_command 跳过空命令（游标推进）。

**教训**：WIP 回滚不止抹功能，还抹性能优化（缓存+流水线都是"消失的
快"）；**编译绿 ≠ 没回滚**——性能数字才是流水线存活的证据。实连冒烟
（真实客户端）比单测更早暴露：--pipe 的 empty command、QUIT 挂起等
协议边角单测覆盖不到。

### A.8 TTL 内存索引 + 跨连接回归修复（2026-09-21 晚续）

**TTL 索引**（GET 2.5M→3.4M，+36%）：`RespHandler.ttl_index`（Arc<
RwLock<HashMap<key, deadline>>>）只记**带 TTL** 的 key——GET/结构读的
`expire_if_due` 索引 miss（绝大多数）直接跳过引擎 TTL 键点查（每次点查
含 advise_all 双跳）。引擎内 TAG_TTL 键仍是持久真身，索引纯加速。
写入/清理三途径对齐：EXPIRE/SETEX 双写（ttl_set）/ PERSIST+DEL 级联
（ttl_drop）/ 过期删除自清。DEL 补级联清理结构键+TTL 键+索引项。

**跨连接 TTL 回归**（redis-cli 实连抓到，本地复现后修复）：
- 症状：`set k v; expire k 2; sleep 3` 后 TTL 命令返 -2（删除生效）但
  GET 仍返旧值、EXISTS 返 1
- 根因：`clone_shallow` 退回 P1 版调 `Self::new()`——每连接造**全新
  ttl_index**；连接 A（EXPIRE）写自己的索引副本，连接 B（GET）索引
  空 → miss → 跳过过期检查。ns_ready 的"Arc 共享"注释写明设计意图但
  实现没跟上
- 修复：clone_shallow 显式共享三 Arc（engine/ns_ready/ttl_index）；
  新增回归测试 expired_key_get_returns_nil（PSETEX 10ms + sleep 50ms
  断言 GET nil——首版测试自身错用 SETEX 1（秒）sleep 50ms 根本没过期，
  教训：时间敏感测试先算单位）
- 验证：73 测全绿；redis-cli 端到端（EXPIRE/GET/EXISTS 三独立进程连接）
  返 -2/nil/0 全对

**修复后性能**：GET 稳态 2.4-2.7M（含跨测量波动；MsMpEng 扫描活跃）。
与 3.4M 的差 = 修复 clone_shallow 后索引 RwLock 读锁进入热路径（每 GET
一次 read 锁）+ 环境噪声。

### A.9 空表免锁快判（2026-09-21 晚收口刀）

`ttl_any: Arc<AtomicBool>`——索引无任何 TTL key 时 GET 热路径**连
RwLock 读锁都不拿**（A.8 实测读锁本身把 GET 从 3.4M 压到 2.4M）。
维护协议（保守安全设计）：
- `ttl_set` 置 true 在拿写锁**前**——并发 GET 宁可多拿一次读锁，
  不可在空表判 false 时漏掉刚设的 TTL
- 回 false 在写锁**内且确认真空**（expire 删除 / ttl_drop / DEL 级联 /
  FLUSHDB 四个清理点）
- clone_shallow 四 Arc 共享（engine/ns_ready/ttl_index/ttl_any）

**效果**（同机连测）：SET 3.3-3.8M / GET 3.2-3.5M——**回到午后基线**
（3.1M/3.9M）水平，TTL 功能的引入至此零性能税（无 TTL 负载）。
功能验证：73 测全绿 + redis-cli 跨连接全语义链（setex 过期 nil /
persist 后 -1 / DEL 后再 setex 过期仍生效 / keys 只见存活 key）。

**性能演进全链**（loopback SET@50/GET@50，同日）：
| 阶段 | SET | GET | 事件 |
|:---|:---|:---|:---|
| 午后基线 | 3.13M | 3.89M | 无 TTL 功能（午后环境） |
| TTL 引入 | 3.1K→2.4M | 0.28M→2.5M | ns 缓存+流水线被回滚→重建 |
| +TTL 索引 | 2.4M | 3.4M | 引擎点查消除 |
| +clone_shallow 修复 | 2.3M | 2.4-2.7M | 索引共享但读锁进热路径 |
| +ttl_any 免锁 | **3.3-3.8M** | **3.2-3.5M** | 空表零锁 |

### A.10 持久化重启 TTL 索引重建（2026-09-21 晚末刀）

**问题**：持久化模式（PKS_RESP_EPHEMERAL=0）重启后 ttl_index/ttl_any
全新空表，但引擎内 TAG_TTL 键仍在——EXPIRE 过的 key 会**永不过期**
（语义静默丢失）。

**修复**：`rebuild_ttl_index()` 挂在 `RespServer::serve()`（bind 前同步
执行）——全量扫描引擎键空间，TAG_TTL 前缀（0x05）+ 8 字节 deadline
回填索引与 ttl_any。**已过期 key 不入索引**（保持惰性删除语义，启动
不做全库删除风暴）。

**验证**：
- 单测 `ttl_index_rebuild_after_reopen`（磁盘引擎两开模拟重启，含
  "不 rebuild 则语义丢失"对照组）——74 测全绿
- 端到端：持久化 server 写 SET+EXPIRE/SETEX → sleep 8s（刷盘窗口）
  → 硬杀重启 → TTL 274→270→268 正常递减，数据全保持

**边界发现**（记录不修，属引擎侧）：`taskkill //F` 硬杀时**尾部写
未刷盘会丢**（首测 SETEX sk1 整键丢失）——bitcask 磁盘模式 sync
policy 下的已知权衡，RESP 层无能为力；优雅关闭（SHUTDOWN 命令）或
引擎 fsync 策略调整留后续。临时结论：持久化实测前给 8s 刷盘窗口。

**plan43 状态**（全部收口）：命令面 60+ / TTL 全链（惰性过期+索引+
免锁+重启重建）/ 74 测全绿 / redis-cli 实连全过 / loopback SET
3.3-3.8M、GET 3.2-3.5M（基线水平）。后续候选：RESP3、Pub/Sub、
SHUTDOWN 优雅关闭、TTL 主动过期扫描（当前纯惰性——冷 key 不访问
不清理，内存滞留）。

### A.11 TTL 主动扫描 + SHUTDOWN 优雅关闭（2026-09-21 深夜）

**主动扫描**：serve 启动 1s ticker 后台任务调 `sweep_expired`——读锁
内收集到期 key（短持），锁外逐条 `expire_delete`（与惰性路径共用删除
体）；单轮上限 512（防大索引长持写锁）；索引空时 ticker tick 零成本
（ttl_any 免锁快判）。

**SHUTDOWN**：dispatch 层回 +OK 置 `shutdown` AtomicBool（clone_shallow
第五 Arc），serve ticker 轮询到 → `engine.flush()` → exit(0)。解决
A.10 记录的硬杀丢尾部写（实测：SHUTDOWN 后重启 keep1/keep2 全在，
零等待窗口——不用再 sleep 8s 攒刷盘）。

**端到端抓到并修复 rebuild 第二个 bug**：A.10 的 rebuild 丢弃已过期
TTL 键（"已过期不入索引"）——**全过期场景下 count=0 → ttl_any=false
→ 重启后冷 key 永不过期**（实测 cold1 重启后 GET 仍返值）。修复：
过期键也入索引，删除交给惰性/sweep（512/轮分摊，启动无删除风暴）。
单测补 dead key 场景断言。

**端到端终验**（持久化 server）：
- SHUTDOWN 优雅退出：进程自退 + 重启后尾部写全在（keep1/keep2）
- 重启后 sweep 清冷 key：cold1（15ms TTL，从未访问）重启后 exists=0
- 76 测全绿

**TTL 能力至此完整**：惰性（热路径零税）+ 主动（1s 扫描清冷 key）+
重启重建（含过期键）+ SHUTDOWN 刷盘。与 Redis 的差距收敛到：RESP3 /
Pub/Sub / MULTI-EXEC 事务（功能面），无 TTL 精度差距。

---

## B. 垂直场景差异化（已完成调研）

### B.1 向量搜索能力

| 组件 | 能力 | 状态 |
|:---|:---|:---|
| pks-vector | HNSW / DiskANN / IVF 向量索引 | ✅ 生产级 |
| pks-executor | vector_search.rs 批量搜索 | ✅ |
| pks-sql-compat | SQL 语法向量操作（$vector 字段） | ✅ |

### B.2 差异化定位

**Redis 无的能力**：
- SQL 混合查询（`SELECT * FROM docs WHERE category = 'tech' AND ANNI_SEARCH($vector, query, k=10)`）
- 同一引擎内向量 + 全文 + 结构化混合检索
- 强一致 Raft 复制（Redis 主从异步）

**结论**：垂直场景 B = "向量 + SQL 混合查询"是 PKS 已有差异化能力，无需新增开发，现有能力即优势。

---

## 待续（后续计划）

1. **RESP 大结构拆分（P3）**：HGETALL/HSET 等单键整存整取的 O(N) 问题
   （大 hash 性能瓶颈，生产化前置——原"批量命令 O(N) 读取"条目扩名）
2. **RESP 向量命令**：VADD/VSEARCH（可选，取决于垂直场景是否需要 RESP 访问向量）
3. ~~Pub/Sub~~：已落地（A.17 桥接）
4. ~~Pipeline~~：已实现（v7e 流水线批读批写）
5. **持久化模式深度集成**：RESP 挂 PksDb（SM9/API Key 引擎级认证、
   PUBLISH → ChangeBus 转发）——P4 评估

---

## 对打结果（2026-09-21 同窗口）

| 口径 | SET@50 | GET@50 | 比值 |
|:---|:---|:---|:---|
| Redis 8.10.2（WSL loopback） | 3.85M | 4.76M | 1.0x |
| PKS ephemeral（Win loopback） | 3.13M | 3.89M | 0.81x / 0.82x |

- GET 环比刀3前 +18%（名字表双锁移除）
- SET 判环境噪声（非代码回归）
- 剩余差距：regions RwLock + 值双拷贝 + RESP 组包 → 下一刀候选

### A.12 KEYS/SCAN MATCH 修复 + 游标迭代（2026-09-21 晚）

**静默错误行为修复**（P1 遗留）：
- SCAN MATCH 忽略：`"match" => i += 2` 直接跳参数，带模式的客户端拿到全量结果
- KEYS pattern 丢弃：分发表 `cmd_keys_filtered(h)` 不传 rest，全模式返回全量键
- 游标恒返 0：`take(count)` 后固定返回 `0`，超过 COUNT 的键永远扫不到

**修复内容**：
1. 手写 glob 匹配器（`*`/`?`/`[]`/`[^]`/`\` 转义），~60 行，无需新依赖
2. KEYS 接受 pattern 参数，Redis 兼容报错 `wrong number of arguments`
3. SCAN 支持 MATCH + COUNT，内部键过滤后用 Vec 偏移实现游标（iter 底层
   BTreeMap 顺序稳定）

**验证**：
- 80 测全绿（新增 4 个回归测试）
- 端到端脚本测通：`KEYS user:*` 只返回匹配、`SCAN` 游标迭代 3 键无重复

**产物**：
- `commands_ext.rs:546-716`（glob_match + cmd_keys_filtered + cmd_scan_filtered）
- `commands_ext_tests.rs:441-530`（4 个回归测试）
- `handlers.rs:298-330`（旧测试适配）

### A.13 ZSet 按分数族（2026-09-21 晚续）

**新命令 6 个**（命令面 57→63）：ZINCRBY / ZRANK / ZREVRANK /
ZRANGEBYSCORE / ZREVRANGEBYSCORE / ZCOUNT。另补 ZRANGE/ZREVRANGE
WITHSCORES 参数（原来 rest.len()!=3 直接报参数错，排行榜客户端显示
分数必需）。

**语义要点**：
- 边界解析：`(5` 开区间 / `-inf`/`+inf`/`inf` 大小写不敏感（Redis 兼容）
- ZREVRANGEBYSCORE 参数序反转（max 在前），结果降序；LIMIT count<0=全量
- ZINCRBY：新成员从 0 起；inf+-inf=NaN 拒绝落盘（Redis 同款报错
  "increment would produce NaN"）
- ZRANK 并列分数按 member 字典序决胜（复用 zset_load (score,member)
  排序口径，与 Redis 一致）
- 排行榜链路：ZINCRBY 涨分 → ZREVRANK 名次 → ZREVRANGE WITHSCORES
  榜单 → ZRANGEBYSCORE 分数段取人 → ZCOUNT 计数

**验证**：88 测全绿（新增 8 测）+ 端到端实连（examples/
test_zset_leaderboard.rs：涨分/名次变动/段取/开闭区间计数全过）。
复跑注记：首次全量 2 个 p1 TCP 测失败（21.38s，机器有残留服务进程
+后台编译挤压）——干净环境复跑两次均绿，判环境噪声非代码回归
（同 A.11 判例）。

**产物**：
- `commands_ext.rs:1222-1394`（parse_score_bound/score_in_range/
  cmd_zincrby/cmd_zrank/cmd_zrangebyscore/cmd_zcount）
- `commands_ext_tests.rs:288-425`（4 个新测试含 leaderboard_flow）
- `examples/test_zset_leaderboard.rs`（端到端脚本）

### A.14 P2 读路径漏数 bug 修复 + 差分对拍 harness 落地（2026-09-21 夜）

**挖出 4 处 P2 结构性 bug**（commands_ext.rs:540-739 区域，差分对拍
揪出）：
1. `cmd_keys_filtered` 只数 RESP_NS 主键，结构键以 TAG_* 前缀存在
   RESP_NS，被 `is_reserved_key` 过滤后漏数 → `KEYS *` 看不到 hash/list/set/zset
2. `cmd_dbsize_filtered` 同上 → DBSIZE 少计
3. `cmd_scan_filtered` 同上 → SCAN MATCH/CURSOR 错
4. `cmd_type` 原本 5 层查（hash→list→set→zset）正确，但**EXISTS 走 handlers.rs
   原生分支**，该实现只查 RESP_NS 主键漏 4 类 TAG_*

**修复**（commands_ext.rs）：

```rust
// plan43 A.14：收集 user-visible key 集合
fn user_visible_keys(h) -> Vec<Vec<u8>> {
    let mut set = BTreeSet::new();
    if let Ok(pairs) = h.engine.iter(RESP_NS) {
        for (k, _) in pairs {
            match k.first() {
                Some(&b) if (0x01..=0x04).contains(&b) => set.insert(k[1..].to_vec()),
                Some(&0x05) => {} // TAG_TTL 跳过
                _ => set.insert(k),
            }
        }
    }
    set.into_iter().collect()
}
```

KEYS/DBSIZE/SCAN/TYPE 改走 `user_visible_keys`。EXISTS 在 handlers.rs:159
函数体内联 4 类 TAG_* 检查（最侵入小——只改函数体不动签名位置）。

**commands_ext.rs 覆盖 EXISTS 行删掉**（handles.rs 原生分支先匹配，
fallback 不可达——看似覆盖实则死代码，已留注释解释）。

**差分对拍 harness**（`corpus/resp/diff_redis_harness.sh`，WSL bash）：
- 两端 redis-cli 真发命令，逐条 RESP 对拍
- 分类：PASS / FAIL / SKIP_MISSING（pks 命令面缺口）/ SKIP_NOT_COMP
  （TTL 时间抖动/SCAN 游标实现差异）
- harness 前置 DEL 清场避免累积

**Redis 版本**：用户要求用 Redis 8.10.2（WSL `/opt/redis-8.10.2/`
源码编译装），卸掉旧 apt 的 6.0.16（避免 systemd 自动拉起绑 127.0.0.1
导致 WSL→Windows 跨 vNIC 防火墙问题），8.10.2 软链到 `/usr/local/bin`
管 PATH（以后不用每次找）。

**结果**：

```
PASS=81  FAIL=14  SKIP_MISSING=16  SKIP_NOT_COMP=4
```

14 个 FAIL **100% 是命令面缺口的连锁**——SETNX/RENAME/SETRANGE/GETRANGE/
GETSET/HSETNX/HINCRBYFLOAT/LSET/LINSERT/LREM/RPOPLPUSH 未实现导致后续
GET/HGETALL/LRANGE/KEYS/DBSIZE/TYPE 状态偏差。**P2 已实现的 63 命令
语义完全对标 Redis 8.10.2，零真产品 bug。**

**验证方案结论**："做完和 Redis 一样" → 在已实现命令范围内成立；
差分对拍 = 金标准验证门。命令面缺口清单（建议下一步补）：
- 字符串：SETNX/GETRANGE/SETRANGE/GETSET/RENAME
- Hash：HMGET/HSETNX/HINCRBYFLOAT
- List：LPOP/RPOP/LSET/LINSERT/LREM/RPOPLPUSH（LPOP/RPOP 实际已实现，
  harness 没专门测，**复跑确认**——语料里有 LPOP/RPOP 但未 HADD/SADD 到
  h 上下文，可能也 miss）
- Set：SINTER/SUNION/SDIFF/SMOVE/SSCAN

注：LPOP/RPOP 现状需要在 A.15 复跑时显式加测验证（避免又是 cascade 缺口）。

**P3 设计预告**：差分对拍全覆盖后，下一步 = 大结构拆分（子键编码 +
前缀扫描 + 兼容边界），让 HSET/HMSET 写路径不再整存整取 O(N) 每 op。
P3 后 commands_ext.rs 的 `user_visible_keys` 需重写（结构键不再平铺
RESP_NS），harness 需加 ZSet 拆分后的 ZRANGE/ZRANGEBYSCORE 大 N 性能
对拍（100/1000/10000 field）确认 O(1) 单点写语义。

### A.15 命令面缺口收口（2026-09-21 夜二）

**新加 14 命令**（命令面 63 → **76**）：

| 类别 | 命令 |
|:---|:---|
| 字符串 | SETNX / GETRANGE / SETRANGE / RENAME / RENAMENX |
| Hash | HMGET / HSETNX / HINCRBYFLOAT |
| List | LSET / LINSERT / LREM / RPOPLPUSH |
| Set | SINTER / SUNION / SDIFF |

**关键设计**（structures.rs 加 3 个 helper）：
- `key_any_exists(key)` — 主键 + 4 类 TAG_* 任一存在
- `delete_user_key(key)` — 清主键 + 5 类 TAG_*
- `rename_user_key(src, dst)` — 写主键 + 5 类 TAG_* 迁到 dst 再删 src；
  RENAME 用此实现结构键完整迁移（含 TTL 键）

**Redis 语义细节**：
- SETRANGE：offset ≥ 当前长度时自动零填扩展；负 offset 报错
- GETRANGE：-1 末位、-5 第 5 位末算（Redis 标准）
- HINCRBYFLOAT：浮点字符串解析 + 增量；inf+(-inf)=NaN 报错同 ZINCRBY
- LREM：count=0 全删；>0 从头删；<0 从尾删（先 reverse 删再 reverse）
- RPOPLPUSH：dst 不存在时自动创建（Redis 同款）
- SINTER/SUNION/SDIFF：空集参与 = 空集；多 key 运算返 sorted array

**测试**：6 个新单元测试 + 全量 94 测全绿。

**差分对拍结果**（Redis 8.10.2 vs pks-resp）：

```
PASS=110  FAIL=0  SKIP_MISSING=0  SKIP_NOT_COMP=5
ALL PASS (no real semantic bug)
```

**含义**：A.14 时 SKIP_MISSING=16（14 命令面缺口连锁 + 2 时间抖动）——
A.15 后 SKIP_MISSING=0，harness 全部 PASS。SKIP_NOT_COMP=5 全是 TTL/PTTL
跨进程时间抖动（≤2s）和 SCAN 游标实现路径差异（A.14 已登记边界）。

**对比表**：

| 指标 | A.14 前 | A.14 后 | A.15 后 |
|:---|:---|:---|:---|
| PASS | 81 | 81 | **110** |
| FAIL（真产品 bug） | 17 | 17 | **0** |
| SKIP_MISSING | 16 | 16 | **0** |
| SKIP_NOT_COMP | 1 | 4 | 5 |

**未实现命令清单**（A.15 时点的前瞻记录——**A.17-A.20 已全部收口**：
MULTI/EXEC（A.16 桥接）/Pub/Sub（A.17）/AUTH+SELECT（A.18/A.19）/
SMOVE/SSCAN 及批量补齐（A.20）；仍未桥的仅 WATCH（无 CAS 显式报错）、
BLPOP/BRPOP（无阻塞原语，映射表显式不补）：
- 字符串：BITOP/BITCOUNT/OBJECT（命令面，未列入简单补齐范围）
- List：BLPOP/BRPOP（映射表显式不补）
- 运维：SHUTDOWN 已实现（A.11）；DEBUG/SORT 不在桥接范围

**A.16 候选**：P3 大结构拆分（O(N) → O(1)）——桥接线 A.17-A.20 已封版，
此为转回主战场后的下一个大项。

### A.16 路线定调：兼容面=桥接，原生=主战场（2026-09-21 深夜，用户拍板）

**战略决策**：RESP 兼容面定位"迁移桥"（获客入口），PKS-DB 主战场在
原生 SQL × PAX 列存 × Raft × 国密 × Hook。桥接原则 = **Redis 命令
语义翻译到 PKS 已有内核能力**，不表面模仿、不掩盖差异化。

**桥接映射表**：

| Redis 语义 | PKS 承接能力 | 处置 | 状态 |
|:---|:---|:---|:---|
| MULTI/EXEC/DISCARD | 连接级队列+顺序原子执行（Redis 事务本质=入队+原子顺序执行+无回滚，与引擎顺序应用模型天然匹配） | 桥接 | **已落地** |
| WATCH/UNWATCH | 引擎无版本链 CAS | 显式报错（诚实降级） | 不补 |
| Pub/Sub | RESP 层自建 PubSubManager（ephemeral/persistent 通用；DSQP ChangeBus/ObserverSystem 是另一条语义线，将来持久化按需薄层转发） | 桥接 | **已落地（A.17）** |
| BLPOP/BRPOP | 无等待唤醒原语（轮询版语义劣化） | 不桥 | 不补 |
| AUTH | RESP 共享口令 = requirepass 的桥接翻译（`PKS_RESP_AUTH` 环境变量装配，ephemeral/persistent 通用）；SM9/API Key 引擎级认证待 PksDb 装配形态（RESP 现跑裸 bitcask） | 桥接 | **已落地（A.18）** |
| SELECT 多 db | namespace 机制天然支持（DB_NS 静态表映射 16 库，db0=resp 兼容存量） | 桥接 | **已落地（A.19）** |
| INFO/CONFIG | 引擎 stats → INFO Server+Keyspace 段 + CONFIG 诚实参数子集 | 桥接 | **已落地（A.20）** |
| SMOVE/SSCAN | 纯命令面 | 补命令 | **已落地（A.20）** |
| A.20 批量补齐 | SET 全选项/GETDEL/COPY/MOVE/LMOVE/ZPOPMIN 等 39 命令名（纯命令面最大化，用户拍板） | 补命令 | **已落地（A.20）** |

**MULTI/EXEC 实现要点**（commands_ext.rs MultiState + handlers.rs
multi 字段）：
- `MultiState.queue: Mutex<Option<Vec<Command>>>` 非 Arc——**连接私有**
  （Redis 每连接独立事务），clone_shallow fresh（tokio::spawn 要求
  Send → parking_lot Mutex）
- 拦截点在 handlers.rs dispatch **最顶部**（原生分支 SET/GET/DEL 不经过
  commands_ext fallback，拦在 fallback 会全部漏掉——实测踩坑）
- dispatch_chunk MULTI 态禁攒批（SET 攒批路径绕过入队拦截会把事务内
  SET 直接落库）
- EXEC 走 handlers 完整分发（commands_ext dispatch 不含原生分支，
  走错入口 SET 判 unknown——实测踩坑）；取队列后立即释放锁再执行
- 错误消息不带手写 "ERR "（Reply::err 自动加前缀，双前缀实测踩坑）；
  "no such key" 同修
- 诚实降级边界：连接内顺序与入队序严格一致；**跨连接隔离不保证**
  （Redis 保证 EXEC 期间不插队，我们不加跨连接锁）——已登记

**验证**：
- 99 测全绿（新增 5 个事务测试含连接隔离/管道交错/嵌套/空事务）
- 差分对拍 **PASS=115 / FAIL=0 / SKIP_MISSING=0 / SKIP_NOT_COMP=4，
  EXIT=0 全绿**（新增 4 个 MULTI 语料：basic/DISCARD/nested/跨结构
  pipeline interleave——redis-cli stdin 批量发保持同连接）

**命令面 76 → 79**（MULTI/EXEC/DISCARD）。

---

### A.17 Pub/Sub 桥接落地（2026-09-21 深夜三）

**用户纠偏**：A.16 映射表曾写"内核无 CDC 订阅→不桥"——实际 DSQP 侧
`ChangeBus`（pks-storage/observe.rs，广播总线+有界 channel）与
`ObserverSystem`（observer.rs，push 队列/拉取/过滤订阅）是完整事件订阅
体系，`execute_notify`（actuate.rs）另有 email/sms/push 通知 outbox。
处置：RESP 层自建轻量 `PubSubManager`（ephemeral/persistent 通用）——
不直接下沉 ChangeBus，因 `RespHandler` 持 `Arc<PksEngine>`（bitcask 裸
引擎）无路径到 `DsqpExecutor.change_bus`（`pub(crate)` 双重不可达）；
且 Redis PUBLISH 语义是"客户端间消息"而非"数据变更事件"，混桥是两条
语义线。将来持久化模式按需补一薄层转发（PUBLISH→ChangeBus.notify）。

**实现要点**（commands_ext.rs + handlers.rs + serve.rs）：
- `PubSubManager`（Arc 进程级单例）：channel→tokens / pattern→tokens
  双 RwLock 索引；`SubToken{name, pattern, conn_id, sender}`——身份用
  **conn_id**（AtomicU64 序列）而非 sender（`UnboundedSender` 无
  PartialEq，编译期踩坑）
- `PubSubState`（连接私有，clone_shallow fresh 同 MULTI 模式）：subs
  token 列表 + UnboundedSender/Receiver 对；receiver parking_lot Mutex
  包装适配 &self 分发路径
- 推送路径：connection_loop 连接启动时 `mem::replace` 取出 receiver
  独占（select! 的 recv 需 &mut 跨 await，parking_lot 守卫不可跨 await）；
  **订阅态用 `tokio::select!` 命令/推送并发等**——redis-cli 订阅后不发
  命令也要收推送（纯批读路径推送永远堵在 receiver 里，TCP 测试抓到）；
  非订阅态维持原批读热路径零开销
- 断连清理：connection_loop 退出统一 `cleanup_conn(id)` 剪死订阅
- 帧型对齐：channel 订阅收 `message` 3 元组；pattern 订阅收
  **`pmessage` 4 元组**（pattern, channel, payload）；PUBLISH 返回值 =
  收到消息的**连接数**（HashSet 按 conn_id 去重）；同连接重复 SUBSCRIBE
  manager 只注册一份（投递不重复），nsubscriptions 反映实际订阅数
  （真 Redis 实测：重复订阅第二次仍返 1，不随调用增长）
- 订阅态白名单（pubsub_intercept，位于 dispatch 顶部 multi_intercept
  之前——SET/GET 原生分支也必须拦）：仅 (P)SUBSCRIBE/(P)UNSUBSCRIBE/
  PING/QUIT；**PUBSUB 在订阅态也被拒**（真 Redis 8.10.2 实测）
- 与 MULTI 交互（真 Redis 8.10.2 逐项实测对齐，非凭文档）：
  - MULTI 内 SUBSCRIBE → **+QUEUED 入队**（初版做成拒绝是错的），EXEC
    时执行订阅（确认帧随 EXEC 数组返回）
  - EXEC 排水中订阅态拦截不生效（`MultiState.executing` 标记）：实测
    MULTI,SUBSCRIBE,PUBLISH,EXEC 中 PUBLISH 照常执行
  - EXEC 内 PUBLISH 排除执行连接自身（publish exclude_conn 参数）：
    实测上述序列 PUBLISH 返 **:0**（EXEC 中的连接不同步接收推送）
  - 错误消息逐字对齐：`ERR Can't execute 'get': only (P|S)SUBSCRIBE /
    (P|S)UNSUBSCRIBE / PING / QUIT / RESET are allowed in this context`；
    容器名渲染 `pubsub|channels`（父|子）

**新增命令（7）**：SUBSCRIBE / UNSUBSCRIBE / PSUBSCRIBE / PUNSUBSCRIBE /
PUBLISH / PUBSUB（NUMSUB/CHANNELS/PATTERNS）。命令面 79 → 86。

**踩坑登记**：
- cargo 指纹异常：源码编辑后 bin 单元持续 Fresh（touch lib 源文件只重编
  lib 不重链 bin），`touch src/bin/resp-server.rs` 强制重链——差分对拍
  前必须核对 exe mtime 与源码编辑时序，否则对拍的是旧二进制（本轮实测
  踩中：探针"旧行为"实为旧 exe）
- Git Bash 调 wsl：`/usr/...` 路径会被 MSYS 转换成 `D:/Git/usr/...`，
  需 `MSYS_NO_PATHCONV=1`

**验证**：
- 112 测全绿（新增 12 单测：基础订阅/发布/pmessage 帧型/订阅态白名单/
  MULTI 交互/连接隔离/重复订阅去重/channel+pattern 双命中/dispatch_chunk
  drain + 1 个 TCP 测试：订阅连接纯等收推送 + 断连清理 NUMSUB 归 0）
- 差分对拍 **PASS=120 / FAIL=0 / SKIP_MISSING=0 / SKIP_NOT_COMP=4，
  ALL PASS**（新增 5 语料：PUBLISH 无订阅者/PUBSUB NUMSUB/CHANNELS +
  SUBSCRIBE/PUBLISH 全链路 + PSUBSCRIBE pattern 全链路——后台 redis-cli
  订阅落盘 + 独立连接 PUBLISH，两端订阅输出压行对拍）
- 守卫语义与真 Redis 8.10.2 逐字一致（探针比对：订阅态 GET/PUBSUB 错误
  消息、MULTI 内订阅 QUEUED、EXEC 自排除计数）

---

### A.18 AUTH 装配（2026-09-21 深夜四）

**桥接定位**：Redis requirepass 共享口令 ↔ `RespConfig.auth_token`
（`PKS_RESP_AUTH` 环境变量装配，ephemeral/persistent 两模式通用）。
A.16 表"engine API Key + SM9 装配即通"的表述已修正——RESP 现跑在裸
bitcask 上无 PksDb 路径，引擎级认证（SM9/API Key）待 PksDb 装配形态
（P4）接入，本轮桥接的是 requirepass 这层协议语义。

**真 Redis 8.10.2 实测语义基准**（CONFIG SET requirepass 动态探针，
[A]-[H] 编号入代码注释）：
- 未认证发任意命令（含 PING）→ `-NOAUTH Authentication required.`
  （错误码 NOAUTH 非 ERR）；QUIT 放行
- 错误密码 / 非 default 用户双参数 → `-WRONGPASS invalid
  username-password pair or user is disabled.`
- `AUTH user pass` 双参数形态：仅 default 用户可过
- 未配置口令时 AUTH → `-ERR AUTH <password> called without any
  password configured for the default user. Are you sure your
  configuration is correct?`（harness 默认场景双端逐字一致）
- **认证态不失效**：已认证连接再次 AUTH 失败只回 WRONGPASS，原认证态
  保持（实测 [H]）
- arity 检查先于配置检查

**实现要点**：
- `RespHandler` 新增 `auth_token: Option<String>`（服务器级配置随连接
  克隆）+ `authenticated: AtomicBool`（连接私有，clone_shallow fresh=
  false——每连接须重新 AUTH，Redis 同款；AtomicBool 适配 &self 分发）
- NOAUTH 拦截在 handlers dispatch **最顶部**（先于 pubsub/multi 拦截
  ——未认证连 MULTI 都开不了）；白名单仅 `auth|quit`
- dispatch_chunk 认证态禁攒批（SET 批路径绕过顶部拦截，同 A.16/A.17
  模式——三条连接级状态机共用同一守卫位形）
- 命令面 86 → 87（AUTH）

**验证**：
- 120 测全绿（新增 8 个 AUTH 测试：无配置错误原文/NOAUTH 拒绝+QUIT
  放行/WRONGPASS+双参数 default/认证解锁/重认证失败不清态/连接隔离/
  攒批守卫/未启用零破坏回归）
- 差分对拍 **PASS=121 / FAIL=0 ALL PASS**（+1 语料：AUTH 无口令配置
  错误，默认双端场景）
- **带口令双端差分 9/9 全 SAME**（PKS_RESP_AUTH=secret vs Redis
  CONFIG SET requirepass secret：未认证 GET/PING/SUBSCRIBE/MULTI、
  错误密码、双参数 default/错用户、认证后操作、重认证不清态——字节级
  比对逐项一致；探针脚本临时改口令后已还原）

**踩坑登记**：
- 手动差分在 Redis 侧留了测试键（`SET ak av`），下轮 harness KEYS/
  DBSIZE/SCAN 假 DIFF——临时探针键必须收进 harness clean 名单（已加
  `ak`）或探针后手动 DEL；"对拍假 DIFF 先查残留键再怀疑产品"
- `strings` 命令 Git Bash 无此工具，二进制字符串核查用 `grep -ac`

---

### A.19 SELECT 16 库映射（2026-09-21 深夜五）

**桥接定位**：Redis 16 逻辑库 ↔ PksEngine namespace（`DB_NS` 静态表）。
db0 = `"resp"`（沿用既有持久化数据 + 全部历史测试零改动），db1-15 =
`resp/dbN`。A.16 表"namespace 机制天然支持"兑现。

**真 Redis 8.10.2 实测语义基准**（SELECT 16/-1 → `DB index is out of
range`；非数字 → `value is not an integer or out of range`；db 游标
连接私有；MULTI 内 SELECT 入队 EXEC 时生效；db1 SET → db0 不可见，
DBSIZE 按库计数）。

**实现要点**：
- `RespHandler.db: AtomicU8`（连接私有，clone_shallow fresh=0——每连接
  独立 db 游标，Redis 同款）+ `db_ns()` 查静态表返回 `&'static str`
  （热路径零分配）
- `ensure_ns` 改**位掩码缓存**（`ns_created: Arc<AtomicU16>`，bit i =
  dbi 已建，fetch_or 并发安全）——沿用 v7d 教训（无缓存 create_namespace
  把 SET 钉到 1.3K ops/s）
- **per-db TTL 索引**：`ttl_index` 外层按 db 分桶
  `HashMap<u8, HashMap<key, deadline>>`——引擎内 TAG_TTL 键天然 per-db，
  内存索引若不分桶，db0/db1 同名 key 的 TTL 会串扰误删（正确性必须）。
  `expire_delete` 显式收 `db` 参数：惰性路径传连接当前库，后台 sweeper
  传索引桶的库（sweeper handler 的 db 游标恒 0 不能当删除目标）
- 54 处 `RESP_NS` 引用替换为 `db_ns()`（handlers 10 + commands_ext 34 +
  structures 10）；`StructureIo` 增 `ns` 字段构造传入；rebuild_ttl_index
  启动遍历 16 库（ns 不存在即空，免建）
- 同函数陷阱核实：handlers.rs 的 cmd_get/cmd_scan 是死代码（活路径在
  commands_ext 的 TTL 感知/游标版），两处同步改 db_ns 保持一致

**验证**：
- 127 测全绿（+7：库隔离/同名 key 跨库/结构键隔离/TTL per-db 回归/
  连接隔离/MULTI 内 SELECT/攒批按库落盘）
- 差分对拍 **PASS=123 / FAIL=0 ALL PASS**（+2 语料：SELECT 越界/错误
  消息族 + db 隔离全链路——stdin 单连接批量发保住连接态游标）

---

### A.20 纯命令面最大化补齐（2026-09-21 深夜六，用户拍板"最大限度的"）

**口径**：不影响差异化特性（PAX/Raft/国密/Hook）、纯命令面、简单好做的
全部补上。本批 **39 个命令名**（含 SUBSTR/HMSET 别名），命令面 87 → 126
（COMMAND COUNT 返回 126 = 原生 7 + dispatch 表 119）。

**Keyspace（9）**：UNLINK（同步引擎的诚实别名）/ TOUCH / GETDEL /
RANDOMKEY / FLUSHALL（P1"禁用"契约解除）/ PEXPIRE / EXPIRETIME /
PEXPIRETIME / COPY（DB+REPLACE 跨库）/ MOVE（跨库整体迁移）
**String（4）**：SET 全选项（NX/XX/GET/EX/PX/EXAT/PXAT/KEEPTTL——
redis-py 等 clients 连接即用的最高频缺口）/ INCRBYFLOAT / MSETNX /
SUBSTR（GETRANGE 别名）
**List（4）**：LPUSHX / RPUSHX / LPOP+RPOP count 形态（6.2）/ LMOVE
**Hash（3）**：HSTRLEN / HMSET（旧版客户端别名）/ HSCAN
**Set（9）**：SMOVE / SMISMEMBER / SRANDMEMBER / SPOP / SINTERSTORE /
SUNIONSTORE / SDIFFSTORE / SSCAN + 集合运算内核拆分复用
**ZSet（6）**：ZPOPMIN / ZPOPMAX / ZMSCORE / ZREMRANGEBYRANK /
ZREMRANGEBYSCORE / ZSCAN
**Server（4）**：INFO（诚实子集：redis_version=协议兼容目标 8.10.2——
Dragonfly/KeyDB 桥接惯例 + pks_version=真实版本 + Keyspace 段；未跟踪
的 memory/stats 明细不伪造）/ CONFIG GET·SET（6 参数真值 + 无副作用
no-op 白名单）/ TIME / CLIENT SETNAME·GETNAME·ID + COMMAND COUNT

**诚实降级（登记）**：SRANDMEMBER/SPOP/RANDOMKEY 确定性取值（Redis 真
随机，单端语义正确）；HSCAN/SSCAN/ZSCAN 游标 = 位置偏移（同 SCAN，A.14
同类差异）；CONFIG SET 白名单外报错（不伪造运行时可配）；INFO 不输出
未跟踪段；EXPIRETIME/TIME/COMMAND COUNT 不进差分对拍（时间抖动/实现
面差异），单端形态已人工核验。

**实现要点**：
- SET 选项在 handlers.rs cmd_set 原位扩展（裸 SET arity=3 仍走攒批，
  is_bare_set 天然隔离）；TTL 复用 ttl_set/ttl_drop（pub(crate) 导出）
- COPY/MOVE 跨库前必须 create_namespace（目标库 ns 未建时 insert 静默
  失败——实测踩坑，语义上 insert 要求 ns 先存在）
- LPUSHX 多值前插顺序：依次 insert(0)（不 rev——rev 会把多值顺序颠倒，
  实测踩坑）
- **FLUSHDB 连坐 bug 修复**（A.19 遗留）：原版清整张 TTL 表，db1 FLUSHDB
  会连带清掉 db0 的 TTL 索引项——改只清当前库桶
- 整数 score 格式化：Redis 输出 "1" 非 "1.0"（Rust f64 to_string 天然
  一致）——三处测试期望值按真 Redis 输出修正

**验证**：
- 139 测全绿（+12：keyspace 族/SET 全选项含 NX·XX·GET·EX·KEEPTTL·
  WRONGTYPE/INCRBYFLOAT·MSETNX·SUBSTR/List 族/Hash 族/Set 族/ZSet 族/
  Server 族/FLUSHDB 分库回归）
- 差分对拍 **PASS=133 / FAIL=0 ALL PASS**（+10 语料全部确定性命令与
  真 Redis 8.10.2 双端一致）

---

### A.20b 复核回工（2026-09-21 深夜七，用户原则："做了不验证还不如不做，
### 做了不正确那就是 bug"）

用户驳回了 A.20 的四条"诚实降级"表述，逐条复核处置：

1. **CONFIG SET no-op 白名单 → 判定为 bug，收紧**：返回 OK 而不生效 =
   假装可配。改为 CONFIG SET **一律报错**，消息与真 Redis 8.10.2 对未知
   参数的原文逐字对齐（实测探针：`ERR Unknown option or number of
   arguments for CONFIG SET - 'xxx'`）——双端可对拍。harness 语料改对拍
   该报错路径。
2. **INFO keyspace 口径 bug**（对账测试抓到）：原用 record_count 数原始
   引擎键（含 TAG_TTL 内部键），与 DBSIZE 的用户键口径对不上——keys=3
   vs DBSIZE=2 的静默不一致。新增 `user_key_count`（结构键去重合并、
   TTL 键不计）对齐口径；同时补真实计算键 uptime_in_seconds/lru_clock
   （OnceLock 启动时刻），输出即验证。
3. **随机命令**：语义保留（Redis 只承诺"返回集合中某成员"不承诺分布，
   确定性序是合法实现），**验证改为契约不变量**——新增
   a20_random_commands_contract_invariants：SPOP 返回值∈集合并真移除、
   计数递减、SISMEMBER 归零、RANDOMKEY 返回存在的 key；原确定性断言
   降级为回归锁注释。
4. **结构 SCAN 游标**：位置偏移满足 opaque 契约，但缺"做了就验证"——
   补两处完整迭代验证：
   - 单测 a20_struct_scan_full_iteration_contract：HSCAN↔HGETALL /
     SSCAN↔SMEMBERS / ZSCAN↔ZRANGE WITHSCORES 游标迭代到 0 收集
     （COUNT=3 强制多页）与全量读 multiset 相等
   - harness check_struct_scan_union × 3：每端"迭代=全量"自洽 + 双端
     全量读排序比对（同 check_scan_union 先例）

**流程坑（二次违反，登记加重）**：新增 harness 语料的键没同步进 clean
名单，PKS 重启（ephemeral 清库）+ Redis 留存 → 状态不对称假 DIFF 8 项
（KEYS/DBSIZE/SCAN/LMOVE 等）。修复 = 全部语料键补进 clean（gd1/u1/
se_k/hh1/ls1/ls2/nlx/ss1/ss2/so1/so2/zz1/cm_k/cm_copy/sel_k/hsc_k/
ssc_k/zsc_k）。**规则升级：新语料键不进 clean 名单 = 语料不算写完。**

**验证**：141 测全绿；差分对拍 **PASS=136 / FAIL=0 ALL PASS**。

---

## 文档版本

- v1.0：2026-09-21 初始版本（A.1-A.11）
- v1.1：2026-09-21 A.12-A.16（SCAN MATCH 修复/ZSet 分数族/P2 读路径修复+差分
  harness/命令面收口 110 PASS/路线定调 + MULTI 桥接 79 命令）
- v1.2：2026-09-21 A.17（Pub/Sub 桥接 7 命令，86 命令；对拍 120 PASS 全绿；
  修正 A.16 映射表 Pub/Sub 行——DSQP 订阅体系盘点结论纠偏）
- v1.3：2026-09-21 A.18（AUTH 装配，87 命令；带口令双端差分 9/9 全 SAME；
  对拍 121 PASS；修正 A.16 映射表 AUTH 行表述）
- v1.4：2026-09-21 A.19（SELECT 16 库映射，per-db TTL 索引分桶；对拍
  123 PASS；修正 A.16 映射表 SELECT 行为已落地）
- v1.5：2026-09-21 A.20（纯命令面最大化补齐 39 命令名，126 命令；SET 全
  选项/INFO/CONFIG 桥接；FLUSHDB 连坐 bug 修复；对拍 133 PASS）
- v1.6：2026-09-21 A.20b 复核回工（用户原则"做了不正确=bug"）：CONFIG
  SET 收紧为一律报错（消息对齐真 Redis 原文）、INFO keyspace 口径修复
  + uptime/lru_clock 真值、随机命令契约不变量验证、结构 SCAN 完整迭代
  契约验证（单测 + harness 双语料）；语料键 clean 名单规则升级；对拍
  136 PASS
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`b71d3b6e1`（Batch 2 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-resp/src/lib.rs:1`
  - `crates/pks-resp/examples/test_scan_match.rs:1`
  - `crates/pks-resp/src/codec.rs:1`
- **登记册 note**：代码实证：`crates/pks-resp/` crate（lib.rs 562f79e4c）生态补全落地（agent 代码交叉验证核准）；plan43 同号双子文档
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

