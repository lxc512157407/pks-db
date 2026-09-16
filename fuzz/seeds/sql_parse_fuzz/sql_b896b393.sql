WITH locals(ts) AS (VALUES
  ('1900-01-01 00:00:00'::TIMESTAMP), ('1970-01-01 00:00:00'), ('2020-03-29 02:30:00'),
  ('2020-10-25 02:30:00'), ('2024-06-15 12:00:00'), ('2100-01-01 00:00:00'))
SELECT count(*), sum(hash(timezone(name, ts)::VARCHAR))
FROM pg_timezone_names(), locals