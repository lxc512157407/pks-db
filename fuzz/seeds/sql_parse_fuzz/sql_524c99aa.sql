select * from read_csv('{DATA_DIR}/csv/auto/int_bol.csv', auto_detect=false, columns={'a':'varchar'}, types=['BIGINT', 'DATE'])
----
'columns' option specifies 1 column(s), but 'types'/'dtypes'/'column_types' specifies 2 type(s)