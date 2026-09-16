EXPLAIN ANALYZE
SELECT payload
FROM db.t
WHERE k = repeat('a', 80) || 'gate' || repeat('b', 80) || 'tail'