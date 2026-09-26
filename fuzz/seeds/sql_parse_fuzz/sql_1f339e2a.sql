CREATE TABLE integers SORTED BY (i) as select range i from range(10);
----
<REGEX>:.*SORTED BY is not supported for tables in a duckdb catalog.*