INSERT INTO table1 VALUES (1, 1, 1), (2, 2, 2), (3, 3, 3) RETURNING SUM(a);
----
<REGEX>:Binder Error.*Aggregate functions are not supported.*