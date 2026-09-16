SELECT count(*) = 0 AS skip_test FROM xmltest \gset
\if :skip_test
\quit
\endif
SELECT * FROM xmltest