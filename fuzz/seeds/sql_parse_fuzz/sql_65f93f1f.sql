WITH states AS (
    SELECT kahan_sum(v) EXPORT_STATE AS kahan_s, favg(v) EXPORT_STATE AS favg_s
    FROM (VALUES (1::DOUBLE), (2::DOUBLE), (3::DOUBLE)) t(v)
)
SELECT finalize(combine_aggr(kahan_s, 3))::INTEGER, finalize(combine_aggr(favg_s, 3))::INTEGER
FROM states