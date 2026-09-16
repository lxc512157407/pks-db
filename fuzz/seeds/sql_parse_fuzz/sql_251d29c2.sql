SELECT generate_series(start, stop, step) FROM (VALUES
	(timestamptz '2020-01-01', timestamptz '2020-07-01', interval '3' month),
	(timestamptz '2020-12-04', timestamptz '2020-09-01', interval '-1 month -1 day'),
	(timestamptz '2020-03-08', timestamptz '2020-03-09', interval '6' hour),
	(timestamptz '2020-11-02', timestamptz '2020-11-01', interval '-43200' second),
) AS _(start, stop, step)