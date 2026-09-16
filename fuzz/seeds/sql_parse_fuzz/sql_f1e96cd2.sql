SELECT COUNT(a), COUNT(b), COUNT(c), COUNT(filename)
FROM  read_csv_auto(['{TEMP_DIR}/ubn1.csv', '{TEMP_DIR}/ubn2.csv', '{TEMP_DIR}/ubn3.csv'], UNION_BY_NAME=TRUE)