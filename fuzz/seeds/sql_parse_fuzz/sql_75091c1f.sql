SELECT a FROM t ORDER BY NULL, a
----
ORDER BY non-integer literal has no effect