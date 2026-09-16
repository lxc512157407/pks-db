SELECT count(*) FROM sweep_pairs
WHERE octet_length(create_sort_key(b, 'DESC NULLS FIRST')) <> octet_length(b) + 4