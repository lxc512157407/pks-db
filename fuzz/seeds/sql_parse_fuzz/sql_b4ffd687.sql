copy (select range as i, range as j from range(10)) to '{TEST_DIR}/my.parquet' (FIELD_IDS {i:42,i:43})
----
Binder Error