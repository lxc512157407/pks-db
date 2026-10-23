# Plan25 B2-2 — i18n S2 翻译对照表（296 唯一串，执行底稿）

> 状态：✅ 底稿生成（2026-08-21）；执行未启动（等 rustc 不在编 lib）→ 终验注记（2026-09-24）：执行实际已完成（见母文档 plan25.md 各批回填），本文转为**存档底稿**，勿据「未启动」再施工。
> 数据口径：own 域（非 test/bench/demo/fuzz/repro/bug_hunt/debug 文件，mcp 域 defer）
> 442 处 `format!("中文")` 出现 → 去重 **296 唯一串**（HTTP 客户端错误等最高重复 12 次）。
> 执行规则：英文串即 msgid；`{}`/`{name}` 占位符顺序与个数必须保持不变；
> 本表按出现次数排序（高频串优先，改动收益最大）。

## 使用方式

1. 每批按域 grep file:line（见 [plan25-i18n-s2-inventory.md](plan25-i18n-s2-inventory.md) §3）；
2. 逐条对照本表替换中文 → 英文；
3. zh_CN 目录条目 = msgid（英文串）+ msgstr（本表左列中文原串）；
4. `cargo check --lib`（排空窗口）+ 批内冒烟。

## A. 高频组（出现 ≥5 次，机械替换收益最大）

| 原中文 | 英文（msgid） | 次数 |
|:---|:---|---:|
| 解析响应失败: {} | failed to parse response: {} | 12 |
| 创建HTTP客户端失败: {} | failed to create HTTP client: {} | 12 |
| HTTP请求失败: {} | HTTP request failed: {} | 12 |
| API返回错误状态: {} | API returned error status: {} | 12 |
| 未知节点: {} | unknown node: {} | 9 |
| WAL 写入失败: {} | WAL write failed: {} | 8 |
| 获取索引重建写锁失败: {} | failed to acquire index-rebuild write lock: {} | 7 |
| 表 {} 不存在 | table {} not found | 6 |
| 获取知识图谱失败: {} | failed to get knowledge graph: {} | 6 |
| 列存表 {} 不存在 | columnar table {} not found | 6 |
| 获取知识图谱锁失败: {} | failed to acquire knowledge-graph lock: {} | 5 |
| 获取列存管理器失败: {} | failed to get columnar manager: {} | 5 |
| 获取列存管理器锁失败: {} | failed to acquire columnar-manager lock: {} | 4 |
| 获取嵌入配置锁失败: {} | failed to acquire embedding-config lock: {} | 4 |
| 获取嵌入管理器锁失败: {} | failed to acquire embedding-manager lock: {} | 4 |
| 获取向量索引失败: {} | failed to get vector index: {} | 4 |
| 获取 GraphRag 引擎锁失败: {} | failed to acquire GraphRAG engine lock: {} | 4 |
| 知识图谱 '{}' 不存在 | knowledge graph '{}' not found | 4 |
| 任务 '{task_id}' 不存在 | task '{task_id}' not found | 4 |
| 获取向量索引读锁失败: {} | failed to acquire vector-index read lock: {} | 4 |
| 获取向量索引写锁失败: {} | failed to acquire vector-index write lock: {} | 4 |
| 获取 ALT 索引锁失败: {} | failed to acquire ALT-index lock: {} | 4 |
| 节点 {} 不在集群中 | node {} not in cluster | 4 |
| 打开数据库失败: {} | failed to open database: {} | 4 |
| 创建目录失败 {} | failed to create directory {} | 4 |
| built_indices 读锁失败: {} | failed to acquire built_indices read lock: {} | 4 |
| JSON 解析失败: {} | JSON parse failed: {} | 4 |
| 角色不存在: {} | role not found: {} | 4 |
| 获取文本索引读锁失败: {} | failed to acquire text-index read lock: {} | 4 |
| 获取图索引锁失败: {} | failed to acquire graph-index lock: {} | 4 |
| 获取图索引失败: {} | failed to get graph index: {} | 4 |
| 获取去重索引锁失败: {} | failed to acquire dedup-index lock: {} | 4 |
| 获取 CAMAL 调优器锁失败: {} | failed to acquire CAMAL tuner lock: {} | 4 |
| 节点 {} 不存在 | node {} not found | 4 |
| 执行失败: {} | execution failed: {} | 4 |
| 响应读取失败: {} | failed to read response: {} | 4 |
| 刷盘失败: {} | flush failed: {} | 4 |
| 事务 {} 不存在 | transaction {} not found | 4 |
| Raft 复制失败: {} | Raft replication failed: {} | 4 |
| 序列化失败: {} | serialization failed: {} | 4 |
| 获取事务时间表锁失败（rollback）: {} | failed to acquire transaction timetable lock (rollback): {} | 3 |
| 获取事务时间表锁失败（commit）: {} | failed to acquire transaction timetable lock (commit): {} | 3 |
| 获取事务时间表锁失败（begin）: {} | failed to acquire transaction timetable lock (begin): {} | 3 |
| 获取事务时间表锁失败（batch begin）: {} | failed to acquire transaction timetable lock (batch begin): {} | 3 |
| 获取 TextIndex 读锁失败: {} | failed to acquire TextIndex read lock: {} | 3 |
| 获取 TextIndex 写锁失败: {} | failed to acquire TextIndex write lock: {} | 3 |
| 获取 KG 读锁失败: {} | failed to acquire KG read lock: {} | 3 |
| 获取 KG 写锁失败: {} | failed to acquire KG write lock: {} | 3 |
| 获取 GraphIndex 读锁失败: {} | failed to acquire GraphIndex read lock: {} | 3 |
| 获取 GraphIndex 写锁失败: {} | failed to acquire GraphIndex write lock: {} | 3 |
| 获取 DiskANN 索引读锁失败: {} | failed to acquire DiskANN index read lock: {} | 3 |
| 获取 DiskANN 索引写锁失败: {} | failed to acquire DiskANN index write lock: {} | 3 |
| 节点 {} 已存在 | node {} already exists | 3 |
| 节点 '{}' 不存在 | node '{}' not found | 3 |
| 环境变量 {} 解析失败: {} | failed to parse env var {}: {} | 3 |
| 未知子命令 '{}' | unknown subcommand '{}' | 3 |
| 无效范围: {} | invalid range: {} | 3 |
| 序列化失败: {e} | serialization failed: {e} | 3 |
| 反序列化失败: {e} | deserialization failed: {e} | 3 |
| HTTP 请求失败: {} | HTTP request failed: {} | 3 |
| HTTP 客户端构建失败: {} | failed to build HTTP client: {} | 3 |
| gRPC 请求失败: {} | gRPC request failed: {} | 3 |
| 写入文件失败 {:?}: {e} | failed to write file {:?}: {e} | 3 |
| 读取文件失败 {:?}: {e} | failed to read file {:?}: {e} | 3 |

## B. embedding 插件组（provider 统一句式，可整组处理）

| 原中文 | 英文（msgid） |
|:---|:---|
| 阿里通义不支持 {:?} 类型的向量化 | Tongyi does not support embedding of {:?} content type |
| 火山引擎不支持 {:?} 类型的向量化 | Volcengine does not support embedding of {:?} content type |
| 智谱 AI 不支持 {:?} 类型的向量化 | Zhipu AI does not support embedding of {:?} content type |
| OpenAI 不支持 {:?} 类型的向量化 | OpenAI does not support embedding of {:?} content type |
| Ollama 不支持 {:?} 类型的向量化 | Ollama does not support embedding of {:?} content type |
| Cohere 不支持 {:?} 类型的向量化 | Cohere does not support embedding of {:?} content type |
| provider {} 需要 api_key | provider {} requires api_key |
| provider {} 不支持远程配置 | provider {} does not support remote configuration |
| 未知的 provider: {} ({}) | unknown provider: {} ({}) |
| 预设 {} 不支持远程配置 | preset {} does not support remote configuration |

## C. 表/字段/事务语义组（StorageError 类业务语义，允许 format! 铁律 19）

| 原中文 | 英文（msgid） |
|:---|:---|
| 表名解码失败: {} | failed to decode table name: {} |
| 表名 UTF-8 错误: {} | table name is not valid UTF-8: {} |
| 表 '{}' 未授权访问 | table '{}' not authorized for access |
| 表 '{}' 为不可变系统表，禁止 UPDATE | table '{}' is an immutable system table; UPDATE forbidden |
| 表 '{}' 为不可变系统表，禁止 TRUNCATE | table '{}' is an immutable system table; TRUNCATE forbidden |
| 表 '{}' 为不可变系统表，禁止 DELETE | table '{}' is an immutable system table; DELETE forbidden |
| 表 '{}' 不存在，无法删除 | table '{}' not found; cannot delete |
| 列 '{}' 类型解析失败: {e} | failed to parse type of column '{}': {e} |
| 字段 '{}' 在多个表中存在，已全部返回 | field '{}' exists in multiple tables; all returned |
| 字段 '{}' 不在表 '{}' 的 schema 中 | field '{}' not in schema of table '{}' |
| select 字段 '{}' 不在表 '{}' 中 | select field '{}' not in table '{}' |
| 未知列 '{}'（不在表 schema 中，将被静默丢弃——请检查列名） | unknown column '{}' (not in table schema; will be silently dropped — check column names) |
| batch 缺少主键列 '{pk_field_name}'（无法转换，请确认 schema） | batch is missing primary-key column '{pk_field_name}' (cannot convert; check schema) |
| 行必须是 JSON 对象，实际: {} | row must be a JSON object, got: {} |
| 键 {} 未找到 | key {} not found |
| 需先解除依赖关系：{} → {} | dependency must be removed first: {} → {} |
| 版本 {version_id} 不存在 | version {version_id} not found |
| 模板 '{name}' 不存在 | template '{name}' not found |
| 源表 '{}' 不存在 | source table '{}' not found |
| 目标节点 '{}' 不存在 | target node '{}' not found |
| 源节点 '{}' 不存在 | source node '{}' not found |
| 未注册的 Agent: {} | unregistered agent: {} |
| 角色 {} 不存在 | role not found: {} （注意与"角色不存在: {}"统一为一条） |
| 未知的过滤运算符 '{}'，支持的运算符: {} | unknown filter operator '{}', supported: {} |
| 暂不支持运算符: {:?} | operator not yet supported: {:?} |
| 未知操作 '{}'（可能是拼写错误） | unknown operation '{}' (possible typo) |
| 未知事务控制语句: {kind} | unknown transaction-control statement: {kind} |
| 未知 op: {} | unknown op: {} |
| 未知 crypto_guard key_version: {} | unknown crypto_guard key_version: {} |
| 未知 WalOpType: {} | unknown WalOpType: {} |
| 操作 '{}' 未在白名单中 | operation '{}' not whitelisted |

## D. IO/持久化/序列化组

| 原中文 | 英文（msgid） |
|:---|:---|
| 读取失败: {e} | read failed: {e} |
| 读取备份文件失败: {} | failed to read backup file: {} |
| 读取备份文件元数据失败: {} | failed to read backup-file metadata: {} |
| 读取备份临时文件失败: {} | failed to read backup temp file: {} |
| 读取 entity_graph.json 失败: {} | failed to read entity_graph.json: {} |
| 读取 HTTP 响应失败: {} | failed to read HTTP response: {} |
| 读取水印状态失败: {e} | failed to read watermark state: {e} |
| 读 undo body 失败: {e} | failed to read undo body: {e} |
| 读 txn_id_len 失败: {e} | failed to read txn_id_len: {e} |
| 读 txn_id 失败: {e} | failed to read txn_id: {e} |
| 读 sk_len 失败: {e} | failed to read sk_len: {e} |
| 读 old_bytes 失败: {e} | failed to read old_bytes: {e} |
| 读 magic 失败: {e} | failed to read magic: {e} |
| 读 crc32 失败: {e} | failed to read crc32: {e} |
| 设置读超时失败: {} | failed to set read timeout: {} |
| 设置写超时失败: {} | failed to set write timeout: {} |
| 解析水印状态失败: {e} | failed to parse watermark state: {e} |
| 序列化水印状态失败: {e} | failed to serialize watermark state: {e} |
| 写入水印状态失败: {e} | failed to write watermark state: {e} |
| 序列化 entity_graph 失败: {} | failed to serialize entity_graph: {} |
| 序列化 entity {} 失败: {} | failed to serialize entity {}: {} |
| 序列化 auto_id 失败: {} | failed to serialize auto_id: {} |
| 持久化 auto_id.dat 失败: {} | failed to persist auto_id.dat: {} |
| 反序列化 schema {} 失败 | failed to deserialize schema {} |
| 反序列化 entity_graph 失败: {} | failed to deserialize entity_graph: {} |
| schema 反序列化失败: {} | schema deserialization failed: {} |
| 刷盘校验和失败: {} | flush checksum failed: {} |
| 写入校验和失败: {} | failed to write checksum: {} |
| 同步备份文件落盘失败: {} | failed to fsync backup file: {} |
| 原子替换备份文件失败: {} | failed to atomically replace backup file: {} |
| 创建备份临时文件失败: {} | failed to create backup temp file: {} |
| 打开备份临时文件失败: {} | failed to open backup temp file: {} |
| 加载 PAX 文件 {} 失败 | failed to load PAX file {} |
| 帧载荷过大: payload_len={payload_len} | frame payload too large: payload_len={payload_len} |
| PAX 列 data_count 过大: {data_count} | PAX column data_count too large: {data_count} |
| PAX ZSTD raw_size 过大: {raw_size} | PAX ZSTD raw_size too large: {raw_size} |
| PAX LZ4 raw_size 过大: {raw_size} | PAX LZ4 raw_size too large: {raw_size} |
| 向量维度非法: dim={dim} | invalid vector dimension: dim={dim} |
| 向量数量过大: count={count} | vector count too large: count={count} |
| 向量头非法: dim={dim}, count={count} | invalid vector header: dim={dim}, count={count} |
| 向量元数据过长: meta_len={meta_len} | vector metadata too long: meta_len={meta_len} |
| SVFUSION: dim={dim} 超过上限 {MAX_DIM} | SVFUSION: dim={dim} exceeds limit {MAX_DIM} |
| .chain_head 持久化失败: {e} | failed to persist .chain_head: {e} |
| B15: 水印状态持久化失败，已回滚内存状态: {e} | B15: watermark-state persistence failed; in-memory state rolled back: {e} |
| WORM 归档写入失败: {e} | failed to write WORM archive: {e} |
| WAL 重放失败: {} | WAL replay failed: {} |
| WAL 读取失败: {} | WAL read failed: {} |

## E. 网络组（Webhook/gRPC/HTTP/DSQP/DNS/DB 连接）

| 原中文 | 英文（msgid） |
|:---|:---|
| Webhook 读取响应失败: {} | webhook: failed to read response: {} |
| Webhook 写入失败: {} | webhook: write failed: {} |
| Webhook TCP 连接失败 ({}): {} | webhook: TCP connect failed ({}): {} |
| Webhook HTTPS 请求失败: {} | webhook: HTTPS request failed: {} |
| X-PKS-Signature base64 解码失败: {e} | failed to base64-decode X-PKS-Signature: {e} |
| DNS 解析失败: {} | DNS resolution failed: {} |
| 无法解析 host 为 IP: {} | failed to resolve host to IP: {} |
| 无法解析 HTTP URL: {} | failed to parse HTTP URL: {} |
| DSQP 转发失败: {} | DSQP forwarding failed: {} |
| DSQP 响应解析失败: {} | failed to parse DSQP response: {} |
| DSQP JSON 解析失败: {} | DSQP JSON parse failed: {} |
| DSQP JSON 解析失败: {} (dup) | （与上一条合并，执行时统一为一处串） |
| PostgreSQL 连接成功（目标表: {}） | PostgreSQL connected (target table: {}) |
| PostgreSQL 连接失败: {} | PostgreSQL connection failed: {} |
| MySQL 连接成功（目标表: {}） | MySQL connected (target table: {}) |
| MySQL 连接失败: {} | MySQL connection failed: {} |
| SQLite 文件不可达: {e} | SQLite file unreachable: {e} |
| 数据库直连导入: {} -> {} | direct database import: {} -> {} |
| 文件不可达: {e} | file unreachable: {e} |
| 无效或不存在路径 '{file_path}': {e} | invalid or nonexistent path '{file_path}': {e} |
| PKS_IMPORT_DIR='{dir}' 无效或不存在: {e} | PKS_IMPORT_DIR='{dir}' invalid or nonexistent: {e} |
| 节点消息签名失败: {} | node message signing failed: {} |
| 节点消息序列化失败: {} | node message serialization failed: {} |
| 成员变更校验失败: {} | membership-change validation failed: {} |
| 成员变更复制失败: {} | membership-change replication failed: {} |

## F. 分布式/Raft 组

| 原中文 | 英文（msgid） |
|:---|:---|
| table={}, key={}: 新路由计算失败 | table={}, key={}: new-route computation failed |
| {} → {} 不可达 | {} → {} unreachable |
| ShardConfigChange 序列化失败: {e} | failed to serialize ShardConfigChange: {e} |
| RLS 拒绝：{} (table={}, key={}): {} | RLS denied: {} (table={}, key={}): {} |

## G. SQL 兼容层组（ST_* 空间函数）

| 原中文 | 英文（msgid） |
|:---|:---|
| ST_{} 第一个参数必须是列名 | ST_{}: first argument must be a column name |
| ST_{} 第一个参数列名为空 | ST_{}: first-argument column name is empty |
| ST_{} 参数格式不支持（需 List 形式） | ST_{}: unsupported argument format (List form required) |
| ST_{} 参数 {} 解析失败: {} | ST_{}: failed to parse argument {}: {} |
| ST_{} 参数 {} 必须是数字表达式 | ST_{}: argument {} must be a numeric expression |
| ST_{} 参数 {} 必须是数字 | ST_{}: argument {} must be numeric |
| ST_{} 参数 {} 必须是常量 | ST_{}: argument {} must be a constant |
| ST_DWithin 参数 {} 解析失败: {} | ST_DWithin: failed to parse argument {}: {} |
| ST_DWithin 参数 {} 必须是表达式 | ST_DWithin: argument {} must be an expression |
| ST_DWithin 参数 {} 必须是数字 | ST_DWithin: argument {} must be numeric |
| ST_DWithin 参数 {} 必须是常量 | ST_DWithin: argument {} must be a constant |
| SQL 转译失败: {} | SQL translation failed: {} |
| SQL 解析失败: {} | SQL parse failed: {} |
| SQL 解析失败 (PksDialect/PostgreSQL 方言: {}) | SQL parse failed (PksDialect/PostgreSQL dialect: {}) |
| SQL 解析失败 (MySQL 方言: {}) | SQL parse failed (MySQL dialect: {}) |
| DDL 语句已接收但暂不支持执行 | DDL statement accepted but not yet supported for execution |
| DROP TABLE 失败: {err} | DROP TABLE failed: {err} |
| CREATE TABLE 失败: {e} | CREATE TABLE failed: {e} |
| CREATE TABLE '{leaf}' 执行成功 | CREATE TABLE '{leaf}' executed successfully |
| CREATE TABLE '{leaf}' 执行成功（未定义主键） | CREATE TABLE '{leaf}' executed successfully (no primary key defined) |

## H. 验证/校验组（数值精度/范围）

| 原中文 | 英文（msgid） |
|:---|:---|
| 精度丢失: {detail} | precision loss: {detail} |
| 类型缩窄: {detail} | type narrowing: {detail} |
| 空值丢失检测失败: {e} | null-loss detection failed: {e} |
| 源 Decimal → 目标 F64，{} 的小数位将丢失 | source Decimal → target F64: fractional digits of {} will be lost |
| 数值精度差异: 源={s} 目标={t} (差 {diff}) | numeric precision difference: source={s} target={t} (diff {diff}) |
| 数值不一致: 源={s} 目标={t} | numeric mismatch: source={s} target={t} |
| 无效浮点数: {} | invalid float: {} |
| 无效整数: {} | invalid integer: {} |
| 无效值: {field} | invalid value: {field} |
| 无效范围起始: {field} | invalid range start: {field} |
| 无效范围结束: {field} | invalid range end: {field} |
| 无效范围下界: {} | invalid range lower bound: {} |
| 无效范围上界: {} | invalid range upper bound: {} |
| 无效范围: {field} | invalid range: {field} |
| 无效步进: {field} | invalid step: {field} |
| 步进必须 > 0: {field} | step must be > 0: {field} |
| 值 {val} 超出范围 [{min}, {max}] | value {val} out of range [{min}, {max}] |
| BOX 内含非数字: {} | BOX contains non-numeric: {} |
| data.{}[{}] 必须是数字 | data.{}[{}] must be numeric |
| data.{} 必须是长度为 {} 的数字数组 | data.{} must be a numeric array of length {} |

## I. 导入/迁移/备份组

| 原中文 | 英文（msgid） |
|:---|:---|
| 无法统计目标表 '{target_table}' 行数: {e} | failed to count rows of target table '{target_table}': {e} |
| 无法统计源表 '{source_table}' 行数: {e} | failed to count rows of source table '{source_table}': {e} |
| 无法探测源表 schema: {e} | failed to probe source-table schema: {e} |
| 抽样比对失败: {e} | sampled comparison failed: {e} |
| copy_engine 失败: {e} | copy_engine failed: {e} |
| register_external_file 失败: {e} | register_external_file failed: {e} |
| MemTable 构造失败: {e} | MemTable construction failed: {e} |
| count batch 构造失败: {e} | failed to build count batch: {e} |
| PKS update 失败: {e} | PKS update failed: {e} |
| PKS insert_many 失败: {e} | PKS insert_many failed: {e} |
| PKS scan 失败: {e} | PKS scan failed: {e} |
| PKS scan_filtered 失败: {e} | PKS scan_filtered failed: {e} |
| payload 序列化失败: {} | payload serialization failed: {} |
| protobuf 解码失败: {} | protobuf decode failed: {} |

## J. 审计/协议/RBAC 序列化组

| 原中文 | 英文（msgid） |
|:---|:---|
| 审计表范围扫描失败 (cursor={}): {e} | audit-table range scan failed (cursor={}): {e} |
| 启动审计 writer 线程失败: {e} | failed to start audit writer thread: {e} |
| 归属盖章失败: {e} | ownership stamping failed: {e} |
| GrantPermission 反序列化失败: {e} | GrantPermission deserialization failed: {e} |
| RevokePermission 反序列化失败: {e} | RevokePermission deserialization failed: {e} |
| CreateRole 反序列化失败: {e} | CreateRole deserialization failed: {e} |
| DropRole 解码失败: {e} | DropRole decode failed: {e} |
| Entity 序列化失败: {} | Entity serialization failed: {} |
| Entity 反序列化失败: {} | Entity deserialization failed: {} |
| EntityDef 序列化失败: {e} | EntityDef serialization failed: {e} |
| GraphEdge 序列化失败: {} | GraphEdge serialization failed: {} |
| GraphEdge 反序列化失败: {} | GraphEdge deserialization failed: {} |
| KG 三元组序列化失败: {} | KG triple serialization failed: {} |
| KG 三元组反序列化失败: {} | KG triple deserialization failed: {} |
| 图谱名解码失败: {} | failed to decode graph name: {} |
| 响应序列化失败: {} | response serialization failed: {} |
| BufWriter into_inner 失败: {e} | BufWriter into_inner failed: {e} |

## K. pksg 组（自研格式 IO 前缀统一）

| 原中文 | 英文（msgid） |
|:---|:---|
| pksg: 读取 magic 失败: {e} | pksg: failed to read magic: {e} |
| pksg: 读文件失败: {e} | pksg: file read failed: {e} |
| pksg: 读取字符串失败: {e} | pksg: failed to read string: {e} |
| pksg: 读取 u8 失败: {e} | pksg: failed to read u8: {e} |
| pksg: 读取 u64 失败: {e} | pksg: failed to read u64: {e} |
| pksg: 读取 u32 失败: {e} | pksg: failed to read u32: {e} |
| pksg: 无效 UTF-8: {e} | pksg: invalid UTF-8: {e} |
| pksg: 原子 rename 失败: {e} | pksg: atomic rename failed: {e} |
| pksg: 创建目录失败: {e} | pksg: failed to create directory: {e} |
| pksg: 创建临时文件失败: {e} | pksg: failed to create temp file: {e} |
| pksg: 写临时文件失败: {e} | pksg: failed to write temp file: {e} |
| pksg: fsync 失败: {e} | pksg: fsync failed: {e} |

## L. 杂项/低频（1-2 次）

| 原中文 | 英文（msgid） |
|:---|:---|
| （事务 {txn_id} 内执行） | (executed within transaction {txn_id}) |
| 高命中率({:.0}%)，高频访问模式 | high hit rate ({:.0}%), hot access pattern |
| 低命中率({:.0}%)，长尾访问模式 | low hit rate ({:.0}%), long-tail access pattern |
| 混合模式，命中率{:.0}% | mixed pattern, hit rate {:.0}% |
| 基于相似工作负载历史推荐（效果得分 {:.2}） | recommended from similar workload history (score {:.2}) |
| 非空 ×{tgt_non_null} | non-null ×{tgt_non_null} |
| 非空 ×{src_non_null} | non-null ×{src_non_null} |
| 自动生成于任务 {} | auto-generated by task {} |
| 结果超过上限被截断，仅返回 {} 条 | result truncated at limit; only {} returned |
| 显示 {} 个表 | showing {} tables |
| {} 文件存在（{} 字节） | {} file exists ({} bytes) |
| 索引 {} 未构建，请先调用 spatial_build_index | index {} not built; call spatial_build_index first |
| 添加 confirm: \" | add confirm: \" |
| 获取{}失败: {} | failed to get {}: {} |
| 获取XX锁失败: {} | failed to acquire lock: {} |
| 获取 metrics 失败: {} | failed to get metrics: {} |
| 任务执行异常: {} | task execution error: {} |
| 任务执行 panic: {} | task execution panic: {} |
| 事务内执行失败: {e} | in-transaction execution failed: {e} |
| 开启事务失败: {e} | failed to begin transaction: {e} |
| 事务 {kind} 完成（txn_id={txn_id}） | transaction {kind} completed (txn_id={txn_id}) |
| 主键唯一性检查失败: {e} | primary-key uniqueness check failed: {e} |
| key={} 的 prev_hash 不是合法 hex: {} | prev_hash of key={} is not valid hex: {} |
| index_plugins 写锁失败: {} | failed to acquire index_plugins write lock: {} |
| built_indices 写锁失败: {} | failed to acquire built_indices write lock: {} |
| TransQL 引擎锁获取失败: {} | failed to acquire TransQL engine lock: {} |
| 无法探测源表 schema: {e} | （同 I 组，去重） |
| JSON 解析错误: {} | JSON parse error: {} |
| IO 错误: {} | IO error: {} |
| PEM 解析失败: {} | PEM parse failed: {} |
| 表名 UTF-8 错误: {} | （同 C 组，去重） |
| 配置写入失败: {} | config write failed: {} |
| 分层配置写入失败: {} | layered-config write failed: {} |
| 超过 QPS 限制 ({}) | QPS limit exceeded ({}) |
| 未知的过滤运算符… | （同 C 组） |

## 执行注意事项

1. **同义合并**：`角色不存在: {}` 等近似串执行时统一为一条 msgid（zh_CN 目录条目可多条映射同一 msgid）；
2. **{} vs {name} 占位符**：翻译只动文字部分，占位符逐字保留（`{}` 位置由各语言语序决定，Rust 格式串按顺序填充，不支持位置交换——英文语序与中文不一致时宁可调整措辞也不改占位符顺序）；
3. **测试断言联动**：428 个中文断言测试文件中有引用这些串的（活跃 97），S3 批次改断言为 `code()` 匹配，与 S2 配对提交（见 i18n-design.md §S2 验收）；
4. **本表覆盖 own 域 296 唯一串**：mcp 域 47 串 defer（同事 WIP），等解禁后按同规则补一批；
5. 串内 `pksg:`/`B15:`/`SVFUSION:` 等技术前缀保留原样（调试定位锚点，不翻译）。
## 收口记录（2026-10-23）

- **判定**：done（实质性审核收口；登记册 `docs/plan-index.md` 该行状态已置 `done`）
- **收口提交**：`acdc0312b`（Batch 4 系列收口提交之一）
- **代码锚点**（实证落地位置，git grep 实定位）：
  - `crates/pks-common/src/i18n/mod.rs:1`
  - `crates/pks-common/src/i18n/zh_CN.tsv:1`
  - `crates/pks-common/tests/i18n_catalog_sync.rs:1`
- **登记册 note**：plan25 子文档 翻译表底稿+执行完成;转存档
- **证据链**：`docs/audit/BATCH-audit-planned-backlog.md`（Batch 1–4 记录）

