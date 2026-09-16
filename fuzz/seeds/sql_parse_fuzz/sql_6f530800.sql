SELECT json_extract_string(item, '$.type'),
       COALESCE(json_extract_string(item, '$.first_name'), json_extract_string(item, '$.company_name'))
FROM (
    SELECT UNNEST(CAST(t.response.service.data.items AS JSON[])) AS item
    FROM read_json_auto('{TEMP_DIR}/nested_heterogeneous.json') t
)
ORDER BY 1, 2