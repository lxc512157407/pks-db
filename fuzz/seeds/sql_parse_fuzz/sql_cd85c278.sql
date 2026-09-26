SELECT
	u.user_id,
	date_trunc('minute', e.event_time) AS truncated_minute
FROM
	users u
LEFT JOIN
	events e
ON
	u.user_id = 1
ORDER BY
	e.event_time ASC