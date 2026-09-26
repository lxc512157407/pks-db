\.
COPY x from stdin WHERE a IN (generate_series(1,5))