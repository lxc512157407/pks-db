COPY test TO '{DATA_DIR}/csv/test/force_not_null.csv' (FORCE_NOT_NULL (col_b), NULL 'test', HEADER 0);
----
<REGEX>:.*Option (FORCE_NOT_NULL|"force_not_null") is not supported for writing.*