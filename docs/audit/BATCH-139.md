# BATCH-139：RESP 消费者组三件套 + Streams 差分对拍（plan70 Phase A+）

> 2026-10-24。用户拍板"1（消费者组）+2（差分对拍补 Streams）都做"。
> Phase A（BATCH-138）七命令之上的组面补全 + 金标准验证门跑通。

## 一、轮子盘点

组元数据复用 `StructureIo::load/store` 原始读写（TAG_SGROUP=0x07，key=流名，
值=StreamGroups 整键面）；BLOCK 等待复用 BATCH-138 的 (db,key) Notify +
`key_notify_waiters` 全员唤醒；serve 拦截臂照 XREAD 同款扩一臂。

## 二、实现

- `structures/sgroup_io.rs`（新）：GroupState{name, last_delivered, pel} +
  PelEntry{id, consumer, deliveries, **delivered_at_ms**}（时间戳是差分对拍
  抓出初版 bug 后补的字段，见 §四）+ TAG_SGROUP 编解码。
- `commands_ext/xgroup_cmds.rs`（新）：XGROUP CREATE（$ / 显式 id / MKSTREAM
  经 `stream_ensure_empty` 建真空流——`store(&[])` 是删键，e2e 抓出）/
  DESTROY、XREADGROUP（`>` 推游标逐条入 PEL；显式 id **精确匹配**重投 deliveries+1；
  BLOCK 走 serve 拦截）、XACK、XPENDING（汇总 + 区间明细）。
- 语义定案（真 Redis 8.10.2 实测背书）：XREADGROUP 空回——`>` 回 null
  array、显式 id 恒 `[key,[]]`；NOGROUP 文案 XREADGROUP 带
  ` in XREADGROUP with GROUP option` 尾缀；BUSYGROUP/NOGROUP 走
  `Reply::raw_err`（原生错误码无 ERR 前缀，codec 新增）。

## 三、BATCH-138 遗漏补齐（盘点 + 对拍双重抓出）

- EXISTS / TYPE / user_visible_keys / user_key_count 不认 TAG_STREAM——
  stream 键在这四处全不可见。补 0x06 折叠 + 0x07 内部键拦截。
- **DEL / RENAME / delete_user_key 不级联 TAG_STREAM/TAG_SGROUP**——DEL 流
  后组键成孤儿、RENAME 流丢数据。三处级联数组补齐（对拍里表现为第二轮
  harness 状态错位假象——教训：**对拍 FAIL 先查两端状态清洁度再判语义**）。

## 四、差分对拍（corpus/resp/diff_redis_harness.sh，WSL Redis 6380 双端）

- +42 场景（Stream 族 23 + 消费者组 19），全程显式 id 规避跨进程毫秒抖动；
  clean 清单补 X 族键 + hcounter；SUNION/SDIFF/SINTER 进 needs_sort
  （Redis set 回序不确定）；XPENDING 明细空闲毫秒进小差值容忍（≤100ms，
  与 TTL 抖动同类）。
- **终态：PASS=176 FAIL=0 SKIP_MISSING=0 SKIP_NOT_COMP=7——ALL PASS**。
- 四轮迭代抓出的真 bug（全部修源码，未改测试）：
  1. XRANGE COUNT 形 arity 拒收（只许 4 参）；
  2. XPENDING 空闲时长拿 entry id 当时刻（天文数字）→ PelEntry 补
     delivered_at_ms；
  3. XREADGROUP 空回/显式 id 回形错（NullArray vs [key,[]] 的分形规则）+
     显式 id 范围读是我臆造（Redis 是精确匹配）；
  4. XADD 冲突文案 `top ID` vs Redis 8.10.2 `top item`；
  5. DEL/RENAME 级联缺口（§三）。
- 方法论沉淀：**对拍 FAIL 三步判——先查双端状态清洁（残留/级联），再查
  回复形态（raw 输出层次），最后才判语义**；本轮 39 FAIL 收敛到 0 的
  过程里约半数是状态错位假象。

## 五、测试

- pks-resp lib **245/245 绿**（+2 e2e：xgroup_lifecycle_e2e 全错误面 +
  xreadgroup_block_wakes_on_xadd 真跨连接 BLOCK 唤醒入 PEL）。
- 对拍 harness 成为 Streams/组面的常驻回归资产（pre-commit 不拦，WSL
  双端在线时手动跑；场景清单见 §四）。
