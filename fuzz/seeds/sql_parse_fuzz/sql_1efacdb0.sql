COPY (SELECT 1 AS a) TO '{TEST_DIR}/test_null_dateformat.json' (FORMAT JSON, dateformat NULL);
----
<REGEX>:Binder Error.*dateformat.*cannot be NULL.*