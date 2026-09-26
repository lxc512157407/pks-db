ALTER TABLE tbl1 SET (foo='baz', buzz='wizz');
----
<REGEX>:.*Not implemented Error: SET .*options.* is not supported for DuckDB tables.*