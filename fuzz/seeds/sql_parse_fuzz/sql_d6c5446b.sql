COPY test_null_option FROM '{DATA_DIR}/csv/test/test_null_option.csv' (NULL 'null,', DELIMITER ',');
----
DELIMITER must not appear in the NULL specification and vice versa