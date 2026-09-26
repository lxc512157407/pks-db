\.
COPY x from stdin WHERE a = row_number() over(b)