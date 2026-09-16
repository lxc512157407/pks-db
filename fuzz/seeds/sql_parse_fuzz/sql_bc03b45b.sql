select * from read_csv('{DATA_DIR}/csv/auto/int_bol.csv', columns={'i':'varchar', 'b':'varchar'}, types=['VARCHAR', 'INTEGER'])
----
column type mismatch at position 2: 'columns' specifies 'VARCHAR' but 'types'/'dtypes'/'column_types' specifies 'INTEGER'