WITH ordinalityCTE AS (
    SELECT r AS range, o AS my_ordinality
    FROM range((select 10)) WITH ORDINALITY AS _(r, o)
    WHERE my_ordinality > 4
) SELECT range, my_ordinality FROM ordinalityCTE ORDER BY range, my_ordinality