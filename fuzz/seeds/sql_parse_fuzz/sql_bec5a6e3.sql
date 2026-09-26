EXPLAIN (ANALYZE, FORMAT x^x) SELECT 42
----
Invalid Input Error: FORMAT requires a single format name, e.g. FORMAT json