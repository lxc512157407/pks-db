CREATE TABLE t2 AS SELECT * FROM range(1000000);
----
<REGEX>:.*Out of Memory Error.*could not allocate block of size.*