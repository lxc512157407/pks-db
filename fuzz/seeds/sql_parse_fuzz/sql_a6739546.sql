SELECT finalize(combine_aggr(s)) FROM (
    SELECT max(v) EXPORT_STATE AS s FROM (VALUES ('banana'), ('apple')) t(v)
    UNION ALL
    SELECT max(v) EXPORT_STATE AS s FROM (VALUES ('cherry'), ('avocado')) t(v)
) t