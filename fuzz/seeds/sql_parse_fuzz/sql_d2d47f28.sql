COPY (SELECT 1 AS a) TO '{TEST_DIR}/test_null_compression.json' (FORMAT JSON, compression NULL);
----
<REGEX>:Binder Error.*compression.*cannot be NULL.*