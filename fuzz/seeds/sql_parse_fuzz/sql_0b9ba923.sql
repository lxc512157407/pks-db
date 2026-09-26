COPY (SELECT 1 AS a) TO '{TEST_DIR}/test_null_date_format.json' (FORMAT JSON, date_format NULL);
----
<REGEX>:Binder Error.*date_format.*cannot be NULL.*