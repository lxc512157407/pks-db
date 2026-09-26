select * from read_json('{TEST_DIR}/my.json', columns={a: 'STRUCT()'})
----
Invalid Input Error: Value "STRUCT()" can not be converted to a DuckDB Type.