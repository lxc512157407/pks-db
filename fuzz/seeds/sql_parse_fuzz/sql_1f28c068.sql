with path AS (
    SELECT '$.duck' p
)
SELECT json_exists('{"duck": null}', p) FROM path