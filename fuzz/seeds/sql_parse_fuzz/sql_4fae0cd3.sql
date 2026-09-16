SELECT x, y FROM t1 UNION ALL BY NAME SELECT y, z FROM t2 ORDER BY 4;
----
<REGEX>:Binder Error.*ORDER term out of range.*