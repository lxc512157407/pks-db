COPY (
    SELECT
        TIMESTAMP_NS '2026-01-02 03:04:05.123456789' AS ts_ns,
        TIMESTAMP_MS '2026-01-02 03:04:05.123' AS ts_ms,
        TIMESTAMP_S '2026-01-02 03:04:05' AS ts_s,
        TIME '03:04:05' AS t
) TO '{TEMP_DIR}/timestampformat_timestamp_variants.json' (FORMAT JSON, timestampformat '%Y/%m/%d %H:%M')