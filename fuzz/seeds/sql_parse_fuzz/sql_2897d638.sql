COPY (SELECT * FROM ordered_only_source LIMIT 0)
TO '{TEST_DIR}/ordered_only_empty'
(FORMAT PARQUET, ORDER_BY (v))