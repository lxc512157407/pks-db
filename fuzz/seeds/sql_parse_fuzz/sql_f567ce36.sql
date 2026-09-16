insert into tbl VALUES
	(3,3,10),
	(3,3,10)
ON CONFLICT (i) DO UPDATE SET
	k = excluded.k