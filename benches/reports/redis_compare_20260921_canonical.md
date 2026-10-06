# Redis vs PKS-DB RESP 协议面对拍（2026-09-21 17:41）

> **📅 2026-10-07 补记（C 臂补齐后的修正）**：本报告 A/B 臂共用的自研 Rust 客户端
> 吞吐上限 ~1.1-1.3M ops/s，双臂同被封顶——"SET 1.09x / PING 1.26x"等反超是
> **客户端天花板处的互有胜负**，不是 PKS 真实领先。redis-benchmark 双端同测
> （快 30-50%、双端无网络税）后 Redis 流水线真值 2.4-3.4M ops/s 浮出，
> PKS 真实位置 ≈ 0.36~0.43x（绝对值仍百万级）。对账细节与根因（ephemeral
> 读路径 journal writer 锁串行化）见 `wire_compare_20261007.md` Redis 线。
> 本报告历史数据不作废——四臂方法论正确，C 臂当时未填是缺口。

> 口径：流水线吞吐，并发 50，流水线 16，每场景 100,000 请求，
> 键空间 100,000（LCG 伪随机，对齐 `redis-benchmark -r 100000`）。
> Redis = 8.10.2（WSL Ubuntu-22.04，（见原始日志））；PKS RESP server = 127.0.0.1:7638（ephemeral 内存模式）。
>
> ⚠️ **网络路径差异必须一起读**：臂 B/C 的 Redis 在 WSL 虚机内，Windows 客户端（臂 B）过去要走 WSL2 虚网卡。
> 臂 C（WSL 内 redis-benchmark，无税）是 Redis 的参照真值。

## 四臂定义

| 臂 | 客户端 | 服务端 | 网络路径 |
|:--|:--|:--|:--|
| A | resp_compare_bench（Win） | PKS-DB RESP server | Windows loopback |
| B | resp_compare_bench（Win） | Redis（WSL） | WSL2 虚网卡 |
| C | redis-benchmark（WSL） | Redis（WSL） | loopback（无税参照） |
| D | resp_compare_bench embedded | PKS 引擎（进程内） | 无网络无协议 |

## 吞吐（ops/s，越高越好）

| 场景 | A: PKS 协议面 | B: Redis（同客户端） | C: Redis（无税参照） | D: PKS 嵌入式 | A/B 同客户端 | A/C 双loopback |
|:--|---:|---:|---:|---:|---:|---:|
| PING | 1,688,271 | 1,338,144 | 3,030,303 | — | 1.26x | 0.56x |
| SET | 1,209,968 | 1,113,504 | 1,694,915 | 1,588,408 | 1.09x | 0.71x |
| GET | 1,162,403 | 1,187,388 | 2,000,000 | 1,853,019 | 0.98x | 0.58x |
| MSET | 399,709 | 388,435 | 423,729 | 150,737 | 1.03x | 0.94x |
| MGET | 297,264 | 434,338 | 704,225 | 193,213 | 0.68x | 0.42x |
| HSET | 781,674 | 982,738 | 1,818,182 | — | 0.80x | 0.43x |
| HGET | 1,240,650 | 1,256,523 | 2,127,660 | — | 0.99x | 0.58x |
| ZADD | 570,925 | 945,013 | 826,446 | — | 0.60x | 0.69x |
| ZRANGE | 736,710 | 793,427 | 1,369,863 | — | 0.93x | 0.54x |
| ZRANGEBYSCORE | 670,185 | 342,767 | 763,359 | — | 1.96x | 0.88x |
| INCR | 795,651 | 1,113,475 | 1,666,667 | 686,243 | 0.71x | 0.48x |
| LPUSH | 714,688 | 1,128,819 | 1,234,568 | — | 0.63x | 0.58x |
| LRANGE | 840,938 | 756,470 | 1,315,790 | — | 1.11x | 0.64x |

> **三列比值的读法（关键，别读混）**：
>
> - **A/B（同客户端）是主对比**：客户端、场景、并发、键空间全同，
>   唯一差异是服务端与网络路径（A=Windows loopback，B=WSL2 虚网卡）。
>   B 含虚网卡税，故此列对 Redis 偏保守——PKS 真实差距比这列显示的更小。
> - **A/C（双 loopback）**：网络路径对等，但客户端不同
>   （resp_compare_bench Rust vs redis-benchmark C）。
>   B/C ≈ 0.5~0.7 说明本基准的 Rust 客户端比 redis-benchmark 慢约 30~50%，
>   因此 A/C 会同时放大客户端的账——不能单独用它下结论。
> - **B/C**：隔离「我的客户端 + 虚网卡」相对「redis-benchmark + loopback」的总差，
>   是客户端开销与网络税的混合量，不是纯网络税。

## 延迟 P50（越低越好）

| 场景 | A: PKS 协议面 | B: Redis（同客户端） | C: Redis（无税参照） | D: PKS 嵌入式 |
|:--|---:|---:|---:|---:|
| PING | 414µs | 500µs | 215µs | — |
| SET | 512µs | 633µs | 431µs | 0µs |
| GET | 602µs | 560µs | 351µs | 0µs |
| MSET | 1768µs | 1817µs | 1527µs | 6µs |
| MGET | 2421µs | 1725µs | 999µs | 5µs |
| HSET | 929µs | 745µs | 375µs | — |
| HGET | 554µs | 538µs | 335µs | — |
| ZADD | 1099µs | 798µs | 727µs | — |
| ZRANGE | 911µs | 905µs | 463µs | — |
| ZRANGEBYSCORE | 1005µs | 2328µs | 831µs | — |
| INCR | 809µs | 652µs | 415µs | 1µs |
| LPUSH | 1002µs | 625µs | 615µs | — |
| LRANGE | 828µs | 830µs | 511µs | — |

## 延迟 P99（越低越好）

| 场景 | A: PKS 协议面 | B: Redis（同客户端） | C: Redis（无税参照） | D: PKS 嵌入式 |
|:--|---:|---:|---:|---:|
| PING | 955µs | 1403µs | 535µs | — |
| SET | 2036µs | 1256µs | 863µs | 1µs |
| GET | 1845µs | 1218µs | 711µs | 0µs |
| MSET | 4351µs | 7372µs | 8223µs | 12µs |
| MGET | 5741µs | 3108µs | 1615µs | 9µs |
| HSET | 2620µs | 1528µs | 1014µs | — |
| HGET | 1649µs | 1162µs | 583µs | — |
| ZADD | 7710µs | 1322µs | 2079µs | — |
| ZRANGE | 3124µs | 1815µs | 935µs | — |
| ZRANGEBYSCORE | 3423µs | 4006µs | 1751µs | — |
| INCR | 2584µs | 1229µs | 1343µs | 2µs |
| LPUSH | 2664µs | 1265µs | 1111µs | — |
| LRANGE | 2472µs | 3354µs | 911µs | — |

## 归因与诚实声明

- 本报告由 --from-log 从 redis_compare_20260921_1729.log 重渲染，未重新测量。
- **架构性差异（非 bug）**：PKS-DB 的 RESP 扩展类型（Hash/List/Set/ZSet）在 `pks-bitcask` KV 引擎上以整对象序列化 blob 存储，HSET/ZADD/LPUSH 是 load-modify-store（O(对象大小)）；Redis 的对应操作是 O(1)/O(log n)。HSET/HGET/ZADD/ZRANGE/LPUSH/LRANGE 六行的差距主要来自这里，不是协议或网络实现问题。
- **内存模型差异**：Redis 全内存（数据量受内存限制）；PKS ephemeral 模式同为内存，持久化模式（`PKS_RESP_EPHEMERAL=0`）落盘。本轮两臂均为内存模式，未测 PKS 持久化形态的写放大。
- **PING 行的意义**：PKS 的 PING 不经引擎（纯协议应答），该行是协议栈 + 网络的最小开销，与存储引擎无关。
