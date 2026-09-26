copy (select range as i from range(10)) to '{TEST_DIR}/my.parquet' (FIELD_IDS 'oops')
----
Binder Error