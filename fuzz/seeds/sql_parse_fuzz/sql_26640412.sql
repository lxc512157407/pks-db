SELECT DISTINCT ON (a) a, b FROM t ORDER BY true, a
----
ORDER BY non-integer literal has no effect