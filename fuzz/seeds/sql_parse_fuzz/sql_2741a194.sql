SELECT a as x FROM (VALUES (1),(2),(3)) t(a)
GROUP BY alias.x + 1
ORDER BY alias.x;
----
Binder Error