COPY (
    SELECT
        (2 * (i % 2048))::DECIMAL(18,2) AS dec_int64,
        (2 * (i % 50))::DECIMAL(4,2) AS dec_int32,
        i
    FROM range(8192) t(i)
) TO '{TEST_DIR}/bloom_decimal.parquet' (
    FORMAT parquet,
    ROW_GROUP_SIZE 2048,
    DICTIONARY_SIZE_LIMIT 4096,
    BLOOM_FILTER_FALSE_POSITIVE_RATIO 0.0001
)