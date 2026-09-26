SELECT ts, make_timestamptz(yyyy, NULL, dd, hr, mn, ss, tz) mts
FROM timeparts
WHERE mts IS NOT NULL