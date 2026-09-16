SELECT * FROM integers GROUP BY i HAVING * > 42
----
not supported