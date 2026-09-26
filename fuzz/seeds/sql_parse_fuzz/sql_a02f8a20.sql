CREATE TABLE test AS SELECT * FROM range(10) t(i);
----
read-only