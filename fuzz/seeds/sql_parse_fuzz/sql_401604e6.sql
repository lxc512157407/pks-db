SELECT
    transaction_id - getvariable('base_transaction_id') as relative_transaction_id,
    query_id - getvariable('base_query_id') as query_id,
FROM duckdb_logs
WHERE
    connection_id=current_connection_id() and
    type='test_logging_transaction'