SELECT
	make_timestamp(2021, 12, 30, 12, 41, 46.123456),
	make_timestamp(NULL, 12, 30, 12, 41, 46.123456),
	make_timestamp(2021, NULL, 30, 12, 41, 46.123456),
	make_timestamp(2021, 12, NULL, 12, 41, 46.123456),
	make_timestamp(2021, 12, 30, NULL, 41, 46.123456),
	make_timestamp(2021, 12, 30, 12, NULL, 46.123456),
	make_timestamp(2021, 12, 30, 12, 41, NULL)