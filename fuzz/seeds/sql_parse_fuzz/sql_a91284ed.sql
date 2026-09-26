SELECT * FROM tbl AT (TIMESTAMP => NOW() - INTERVAL '3 days')
----
Catalog type does not support time travel