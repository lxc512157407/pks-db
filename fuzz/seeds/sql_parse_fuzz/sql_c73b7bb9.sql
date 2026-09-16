SELECT (10-i) AS k, SUM(i) FROM integers GROUP BY k ORDER BY i;
----