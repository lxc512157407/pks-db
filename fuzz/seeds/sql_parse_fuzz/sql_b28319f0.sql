SELECT a AS k FROM t UNION SELECT a AS k FROM t ORDER BY true, k
----
ORDER BY non-integer literal has no effect