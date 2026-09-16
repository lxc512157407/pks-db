SELECT typeof(a), typeof(b), typeof(c)
FROM  read_csv_auto('{TEST_DIR}/ubn*.csv', UNION_BY_NAME=TRUE, dtypes={'c': TINYINT, 'A': DOUBLE, 'C': FLOAT})
LIMIT 1;
----
Duplicate