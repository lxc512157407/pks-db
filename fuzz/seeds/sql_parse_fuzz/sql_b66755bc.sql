SELECT finalize(combine_aggr(s)) FROM (
    SELECT product(v) EXPORT_STATE AS s FROM (VALUES (2.0), (3.0)) t(v)
    UNION ALL
    SELECT product(v) EXPORT_STATE AS s FROM (VALUES (4.0), (5.0)) t(v)
) t