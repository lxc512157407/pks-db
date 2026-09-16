SELECT COUNT(DISTINCT l) FROM lists_tbl group by groups order by l limit 10;
----
GROUP BY clause