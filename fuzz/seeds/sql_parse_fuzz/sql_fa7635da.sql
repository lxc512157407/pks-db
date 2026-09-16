CREATE TABLE test_uncompressed AS SELECT
	case
		when i = 0 or (i % 512 != 0 and (i % 512) < 350 or (i % 512) > 450)
			then false
		else true
	end
	FROM range(getvariable('dataset_size')) tbl(i)