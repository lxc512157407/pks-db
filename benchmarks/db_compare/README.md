# PKS-DB vs 传统数据库对比测试

## 快速开始

### 前置条件

```bash
# PostgreSQL
pip install psycopg2-binary
# 确保 PostgreSQL 16 运行在 localhost:5432

# MySQL
pip install mysql-connector-python
# 确保 MySQL 8.0 运行在 localhost:3306
```

### 运行

```bash
# PostgreSQL（100 万行，25 列）
python3 benchmarks/db_compare/db_compare.py \
  --db postgresql --host localhost --port 5432 \
  --user postgres --password yourpass --database bench --rows 1000000

# MySQL（100 万行，25 列）
python3 benchmarks/db_compare/db_compare.py \
  --db mysql --host localhost --port 3306 \
  --user root --password yourpass --database bench --rows 1000000

# PKS-DB 结果来自 professional_bench（无需额外运行）
# 查看: benches/reports/professional_bench_*.md
```

### 公平性保障

| 项目 | 设置 |
|------|------|
| 数据模型 | 25 列混合型（I64×7 + F64×5 + Bool×2 + String×11），所有库相同 |
| 数据内容 | 相同的 `gen_row(i)` 生成器，按列序输出 |
| 批量写入 | PG 用 `COPY FROM STDIN`，MySQL 用 `LOAD DATA LOCAL INFILE` |
| fsync | MySQL 设 `innodb_flush_log_at_trx_commit=0`（与 PKS-DB 内存模式公平） |
| 预热 | 先 COPY 全量数据，再做查询（排除冷启动） |
| 点查 | 随机 10 万次 `SELECT * WHERE id = ?`，统计 P50/P99 |

### 对比指标

| 指标 | PKS-DB 实测 | PostgreSQL | MySQL |
|------|-----------|-----------|-------|
| **写入吞吐** (rows/s) | 5.57M (Typed) / 2.48M (Binary) | 待测 | 待测 |
| **点查 P99** (µs) | 5.4 | 待测 | 待测 |
| **范围扫描 10%** (ms) | 1.14 | 待测 | 待测 |
| **聚合 SUM** (ms) | 2.4 | 待测 | 待测 |
| **更新吞吐** (ops/s) | 11.7K | 待测 | 待测 |
| **删除吞吐** (ops/s) | 392K | 待测 | 待测 |
| **扫描过滤** (rows/s) | 75M | 待测 | 待测 |

### 文件结构

```
benchmarks/db_compare/
├── README.md              # 本文件
├── db_compare.py          # 主测试脚本（Python）
├── sql/
│   ├── pg_schema_25col.sql    # PostgreSQL 建表
│   └── mysql_schema_25col.sql # MySQL 建表
└── results/               # 测试结果输出目录
```