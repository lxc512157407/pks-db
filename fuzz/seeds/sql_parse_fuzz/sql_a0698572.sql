SELECT id,
       coalesce((date_trunc('day', t) =  TIMESTAMP '2020-06-15 12:00:00')::VARCHAR, 'NIL'),
       coalesce((date_trunc('day', t) <> TIMESTAMP '2020-06-15 12:00:00')::VARCHAR, 'NIL')
FROM ts ORDER BY id