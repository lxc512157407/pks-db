SELECT CAST('{a: 3, b:{c: 8}}}' AS STRUCT(a INT, b STRUCT(c INT)));
----
can't be cast to the destination type STRUCT(a INTEGER, b STRUCT(c INTEGER))