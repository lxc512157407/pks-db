-- PKS-DB vs MySQL 对比测试 Schema（25 列）

DROP TABLE IF EXISTS bench_25col;

CREATE TABLE bench_25col (
    id        BIGINT PRIMARY KEY,
    i64_0     BIGINT,
    i64_1     BIGINT,
    i64_2     BIGINT,
    i64_3     BIGINT,
    i64_4     BIGINT,
    i64_5     BIGINT,
    i64_6     BIGINT,
    f64_0     DOUBLE,
    f64_1     DOUBLE,
    f64_2     DOUBLE,
    f64_3     DOUBLE,
    f64_4     DOUBLE,
    bool_0    TINYINT(1),
    bool_1    TINYINT(1),
    str_0     VARCHAR(64),
    str_1     VARCHAR(64),
    str_2     VARCHAR(64),
    str_3     VARCHAR(64),
    str_4     VARCHAR(64),
    str_5     VARCHAR(64),
    str_6     VARCHAR(64),
    str_7     VARCHAR(64),
    str_8     VARCHAR(64),
    str_9     VARCHAR(64),
    str_10    VARCHAR(64)
) ENGINE=InnoDB DEFAULT CHARSET=utf8mb4;

-- 关闭 fsync（与 PKS-DB 内存模式公平对比）
SET GLOBAL innodb_flush_log_at_trx_commit = 0;
SET GLOBAL sync_binlog = 0;
