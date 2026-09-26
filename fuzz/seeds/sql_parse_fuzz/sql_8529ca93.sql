SELECT ts, DATE_PART('{partcode}', ts) AS p, DATE_PART(['{partcode}'], ts) AS s
FROM timestamps
WHERE p <> s['{partcode}']