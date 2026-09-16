SELECT NOT (a OR b), (NOT a) AND (NOT b)
FROM (VALUES (1, NULL::BOOLEAN, TRUE),
             (2, NULL::BOOLEAN, FALSE),
             (3, TRUE, NULL::BOOLEAN),
             (4, FALSE, NULL::BOOLEAN)) v(id, a, b)
ORDER BY id