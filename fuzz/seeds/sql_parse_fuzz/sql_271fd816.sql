CREATE TABLE test_hive_default_collision AS
SELECT *
FROM (VALUES ('__HIVE_DEFAULT_PARTITION__', 1), (NULL, 2), ('ok', 3)) v(p, id)