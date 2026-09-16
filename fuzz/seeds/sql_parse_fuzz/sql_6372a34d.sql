COPY (SELECT 'a,b' AS x, 'c"d' AS y)
TO '{TEST_DIR}/comment_special.csv' (FORMAT CSV, HEADER false, comment '')