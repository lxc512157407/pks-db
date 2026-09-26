CREATE TABLE east AS SELECT * FROM (VALUES
    ('r1', 100, 140, 12, 2),
    ('r2', 101, 100, 12, 8),
    ('r3', 103,  90,  5, 4)
) east(rid, id, dur, rev, cores)