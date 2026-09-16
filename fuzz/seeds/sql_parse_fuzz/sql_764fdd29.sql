SELECT ROW(1, 2) IN (SELECT i1.i, i1.i + 1)
FROM integers i1
----
not yet supported