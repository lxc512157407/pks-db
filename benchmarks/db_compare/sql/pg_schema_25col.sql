-- PKS-DB vs PostgreSQL 对比测试 Schema（25 列）
-- 对应 PKS-DB make_schema_25col: id + i64×7 + f64×5 + bool×2 + str×11

-- 清理旧表
DROP TABLE IF EXISTS bench_25col;

-- 创建表
CREATE TABLE bench_25col (
    id        BIGINT PRIMARY KEY,
    i64_0     BIGINT,
    i64_1     BIGINT,
    i64_2     BIGINT,
    i64_3     BIGINT,
    i64_4     BIGINT,
    i64_5     BIGINT,
    i64_6     BIGINT,
    f64_0     DOUBLE PRECISION,
    f64_1     DOUBLE PRECISION,
    f64_2     DOUBLE PRECISION,
    f64_3     DOUBLE PRECISION,
    f64_4     DOUBLE PRECISION,
    bool_0    BOOLEAN,
    bool_1    BOOLEAN,
    str_0     TEXT,
    str_1     TEXT,
    str_2     TEXT,
    str_3     TEXT,
    str_4     TEXT,
    str_5     TEXT,
    str_6     TEXT,
    str_7     TEXT,
    str_8     TEXT,
    str_9     TEXT,
    str_10    TEXT
);

-- 为非主键列建索引（公平对比：PKS-DB 自动建 zone_map）
-- CREATE INDEX idx_i64_0 ON bench_25col(i64_0);

-- 统计信息
-- SELECT pg_size_pretty(pg_total_relation_size('bench_25col')) AS table_size;
