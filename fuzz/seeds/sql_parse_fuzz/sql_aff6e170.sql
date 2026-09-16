SELECT COUNT(i) AS i FROM integers HAVING integers.i=5 ORDER BY i;
----
Binder Error: column "i" must appear in the GROUP BY clause