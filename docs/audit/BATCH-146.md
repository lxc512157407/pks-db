# BATCH-146：Redis 广度差分扫描器（首个广度水位 + 三产品面收口）

> 2026-10-27。起因：Redis 生态深度 harness（185 手挑探针）全绿后，广度
> （语料级普查）完全空白——`corpus/resp/` 只有一个 harness 脚本。本批补
> 广度设施并顺手收掉扫出的全部真差异。

## 一、设施

`corpus/resp/breadth_diff_scan.sh`——场景族 × 参数模板自动展开：

- 9 族 × N 展开（string-basic / string-numeric / list / hash / set /
  zset / key-lifecycle / stream / boundary-errors），N=25 时 225 序列
  约 2500 命令；
- **逐命令比对**（非整序列）：集合命令块排序（无序语义）、TTL ±秒窗抹平
  ——容差口径沿用深度 harness 定案；
- 明细落 `/tmp/breadth_fail.log`（命令 → 双端输出），FAIL 是产物不是事故。

## 二、首个广度水位 → 全绿轨迹

| 时点 | 结果 | 归因 |
|:---|:---|:---|
| 首跑 | 199/225（88.4%） | 26 FAIL 两族 |
| 收口后 | **225/225（100%）** | —— |

两族真差异（全产品面，非容差）：

1. **WRONGTYPE 错误面缺失**（25 FAIL）：`SET k str` 后 LPUSH/HGET/ZADD
   对 k，真 Redis 报 `WRONGTYPE`，pks 曾静默落结构 / 返空——**形态混用
   即数据损坏面**（string 键被 list 覆写会丢原值）。修三层：
   - 写侧闸门下沉 `StructureIo::store/store_raw`（`wrongtype_guard`）——
     一次覆盖全部结构写路径；
   - 读侧/Option 链路命令层闸（`wrongtype_if_present`：HGET/LRANGE 读侧
     + HSET/ZADD 的 `*_mixed` Option 链路会把闸门 Err 吞成 None）；
   - 文案对齐：`raw_err`（`-WRONGTYPE …` 无 ERR 前缀——协议错误码词，
     客户端按错误码分派）+ 25 处 `xxx failed: {e}` 包裹层 WRONGTYPE 透传臂。
   - **豁免面（18/6 单测红教训）**：TAG_TTL（与值键共存：SET+EXPIRE）与
     TAG_SGROUP（与同名 STREAM 共存：消费组元数据）不做占位检查；
     SGROUP 宿主 STREAM 存在是合法态。
2. **INCRBYFLOAT 浮点尾差**（1 FAIL）：1.5+0.14 → pks
   `1.6400000000000001` vs r8 `1.64`——r8 用 long double 计算。修：操作数
   1e12 定标 i128 十进制加法 + 剥零渲染（0.1+0.2=0.3 / 2.5+0.5=3 /
   负值全对齐）；科学计数/超 12 位小数回退 f64（诚实边界：Rust 无
   80-bit 浮点，long double 全域不可达）。
3. **ZADD nan 顺序面**：真 Redis 参数校验先于键类型检查（
   `ZADD <string键> nan s` 报 not a valid float 而非 WRONGTYPE）——
   score 批量校验（含 nan 显式拒，Rust parse 收 nan）提闸门前。

## 三、验证账

- 广度：225/225（25 展开 × 9 族）；
- 深度 harness：184-185/0（SKIP 7-8 临界摆动，语义同）；
- pks-resp lib：255/255（新增 wrongtype_gates + incrbyfloat_scaled_render
  两锚）；
- 单测红两次教训实锚：闸门豁免面（TTL 12 红 / SGROUP 6 红）。

## 四、移交

- 广度 N 可继续放大（N=100 → 900 序列）或加族（BITMAP/HLL/GEO/SCAN
  游标族）——设施已幂等（双端 FLUSHALL 前置）；
- INCRBYFLOAT 定标边界（>12 位小数）与 long double 全域差——极端精度
  另案（语料无此面）；
- MySQL 侧 MTR 语料 query 断言面（现只有 statement 口径）——另立项。

## 五、扩面（2026-10-27 同日第二刀）：9→18 族，450/450 全绿

新 9 族：bitmap（SETBIT/GETBIT/BITCOUNT/BITPOS 稀疏位）、hll（PFADD/
PFCOUNT/PFMERGE）、multi-key（MSET/MGET 保序/DEL 批量）、rename-getset、
special-chars（空格/引号/UTF-8）、expire-bounds（PEXPIRE/PERSIST/
EXPIREAT 时间戳形/EXPIRE 0）、list-extended（LPOS/LINSERT/LPUSHX）、
hash-numeric（HINCRBY/HSETNX/HINCRBYFLOAT）、zset-extended（ZINCRBY/
ZRANGEBYLEX/ZREMRANGEBYSCORE/ZSCORE 缺成员）。

**全一次全绿 4 族**（bitmap/hll/multi-key/special-chars——首刀三面
修复已把结构/编码/错误面全对齐）。

**扩面挖出并收口**：
1. **EXPIRE 0 语义**（真 bug）：`EXPIRE k 0` r8=立即删返 1（键没了），
   pks 曾拒收返 0——修 cmd_expire：0 命中即全形态清除（值键+四结构
   TAG+TTL 元数据）。
2. **LINSERT -1 语义**（真 bug）：pivot 不在时 r8 返 -1、键不存在返 0
   （两态），pks 曾统一返 0。
3. **命令面 +5**：EXPIREAT/PEXPIREAT（unix 时间戳形，复用 cmd_expire
   核心相对化）、LPOS（RANK/COUNT/MAXLEN 全参）、ZRANGEBYLEX/
   ZREVRANGEBYLEX（字典序区间 `-`/`+`/`[x`/`(x`+LIMIT，语义锚 r8 逐项
   实测）——TOTAL_COMMANDS 149→154（scan_info + COMMAND COUNT 断言
   同步）。
4. 大数值 TTL 秒级差（EXPIREAT 9999999999 双端差 1-2s）= r8 秒形向上
   取整 + 跨进程毫秒差，容差窗归一（非语义差）。

终账：**广度 450/450（18 族×25）、深度 184/0、pks-resp lib 255/255**。

## 六、终刀（2026-10-27 第三刀）：SCAN 完备性族 + N=100 压力，收档

- **SCAN 迭代完备性族**（BATCH-145 曾定性"不可比对"进 SKIP——本刀破局：
  游标值双端实现不同（r8 反转二进制迭代 / pks 顺序扫描）不比，改断言
  两件可比事：①**终止性**（500 页硬上限内回 cursor 0）②**集合等**
  （循环收键名 sort -u 比对）。三组形态（COUNT 7 / COUNT 1 / 无 COUNT）
  × 30 键灌入全过——BATCH-145 的 SCAN SKIP 面就此有了语义级验证。
- **N=100 压力**：18 族 × 100 参数展开 + 3 SCAN = **1803/1803 两遍幂等
  全绿，零新差异**——参数空间压到这个量级仍无新差异，与"§五 4 族一次
  全绿"互证：命令面收敛已充分，剩余风险在未覆盖命令族（GEO/pubsub/
  事务）而非已覆盖族的参数深处。
- Redis 广度扫描**收档**：18 族 + SCAN 完备性 = 语义面（结构/编码/错误/
  生命周期/迭代）全维度有数据背书。
