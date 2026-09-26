COPY integers FROM '{TEST_DIR}/conversion_error*.parquet'
----
column "a" has type BLOB, but we are trying to load it into column "i" with type INTEGER