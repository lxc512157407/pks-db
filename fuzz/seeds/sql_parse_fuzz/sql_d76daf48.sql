copy (select * from (values
	('{"ts":"epoch"}'),
	('{"ts":"2024-01-01T00:00:00"}')
)) to '{TEMP_DIR}/timestamp_specials_epoch_plain.json' (format csv, quote '', header 0)