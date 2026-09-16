SELECT (
    WITH nt AS (SELECT length(s) AS n)
    SELECT (
        FROM (FROM nt)
        WHERE 'a' = s[n]
    )
) AS ends_in_a
FROM unnest(['a', 'ab']) _(s)