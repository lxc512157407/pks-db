SELECT finalize(combine_aggr(s)) FROM (
    SELECT min({'a': v}) EXPORT_STATE AS s FROM (VALUES (3), (4)) t(v)
    UNION ALL
    SELECT min({'a': v}) EXPORT_STATE AS s FROM (VALUES (5), (1)) t(v)
) t