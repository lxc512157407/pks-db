SELECT 
    user_id, 
    list(DISTINCT cause ORDER BY "date" DESC) FILTER(cause IS NOT NULL) AS causes
FROM user_causes 
GROUP BY user_id;
----
Binder Error: In a DISTINCT aggregate, ORDER BY expressions must appear in the argument list