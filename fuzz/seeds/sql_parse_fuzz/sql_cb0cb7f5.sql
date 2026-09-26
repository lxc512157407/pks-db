SELECT COUNT(*) FROM (SELECT E'https://www.example.com/path\nsecond-line') t1(a)
  JOIN (SELECT regexp_replace(E'https://www.example.com/path\nsecond-line',
                              '^https?://(?:www\.)?([^/]+)/.*$', '\1')) t2(a) USING (a)