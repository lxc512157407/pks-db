SELECT COUNT(*) FROM range(100000000) t1, range(1000) t2
----
Query exceeded maximum execution time