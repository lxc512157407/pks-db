with cte as (select * from read_parquet('does/not/exist/file.parquet'))
select 42