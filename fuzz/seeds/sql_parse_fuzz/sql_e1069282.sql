select pg_read_file('does not exist'); -- error
select pg_read_file('does not exist', true) IS NULL; -- ok
select pg_read_file('does not exist', 0, -1); -- error
select pg_read_file('does not exist', 0, -1, true); -- error
select length(pg_read_binary_file('postmaster.pid')) > 20