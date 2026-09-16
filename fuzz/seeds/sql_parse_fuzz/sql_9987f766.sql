EXPLAIN ANALYZE
COPY (
	WITH c AS MATERIALIZED (SELECT i FROM cte_parquet_source)
	SELECT i FROM c
) TO '{TEST_DIR}/cte_batch_exchange.parquet' (FORMAT parquet)