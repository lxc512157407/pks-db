SELECT * FROM ctv_data \crosstabview
INSERT INTO ctv_data VALUES (1, 10, '*'); -- duplicate data to cause error
SELECT * FROM ctv_data \crosstabview
DROP TABLE ctv_data