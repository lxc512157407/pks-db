CREATE VIEW parquet_scan_row_groups AS
WITH RECURSIVE ops(op) AS (
    SELECT unnest(operator)::JSON AS op FROM '{TEST_DIR}/profiling_output.json'
    UNION ALL
    SELECT unnest((op->'children')::JSON[]) FROM ops WHERE json_array_length(op->'children') > 0
)
SELECT (op->>'row_groups_scanned')::BIGINT AS scanned,
       (op->>'total_row_groups_to_scan')::BIGINT AS total
FROM ops
WHERE op->>'type' = 'TABLE_SCAN'