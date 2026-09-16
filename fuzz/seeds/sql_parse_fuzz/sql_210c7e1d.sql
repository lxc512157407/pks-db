select * from read_csv('{DATA_DIR}/csv/nullpadding.csv',null_padding=true, columns={
'a': 'INTEGER','b': 'INTEGER','c': 'INTEGER','d': 'INTEGER', 'e': 'INTEGER'}, auto_detect = false, filename = true)
where a = 10 and d = 10000