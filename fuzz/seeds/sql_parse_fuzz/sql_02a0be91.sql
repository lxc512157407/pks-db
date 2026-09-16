COPY (
    SELECT (i % 2)::INTEGER AS g, 0::BIGINT AS v
    FROM range(4096) t(i)
    ORDER BY g
) TO '{TEST_DIR}/zero_sum_dict.parquet' (FORMAT PARQUET)