CREATE TABLE tbl AS
SELECT i, 'thisisalongstring'||(i%5000)::VARCHAR AS str
FROM range(100000) t(i)