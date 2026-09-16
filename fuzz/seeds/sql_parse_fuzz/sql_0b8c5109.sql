SELECT count(*) FROM case_pruning
WHERE (CASE WHEN x % 2 = 0 THEN x ELSE x END) > 5000