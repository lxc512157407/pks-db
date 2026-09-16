SELECT count(*) FROM glob(no_such_file.csv);
----
Deprecated implicit conversion of unbound identifiers to strings in table function arguments detected