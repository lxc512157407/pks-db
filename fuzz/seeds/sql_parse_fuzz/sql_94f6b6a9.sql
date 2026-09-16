create view v as
SELECT a, b, c, d
FROM  read_csv('{DATA_DIR}/csv/union-by-name/null_padding/*.csv', UNION_BY_NAME=TRUE, sample_size = 1, null_padding = 1)
ORDER BY a,b,c,d