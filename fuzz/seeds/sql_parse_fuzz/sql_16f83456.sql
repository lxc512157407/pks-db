CREATE MACRO mock_status(h) AS TABLE
  SELECT 'ready' AS state, MAP {'uri': 'quack:localhost:9494', 'attached_db_type': 'quack'} AS result