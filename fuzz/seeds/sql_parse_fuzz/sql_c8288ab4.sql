CREATE TABLE sweep AS
SELECT len, pos, esc,
       CASE WHEN pos >= len THEN repeat('\xAA'::BLOB, len)
            ELSE repeat('\xAA'::BLOB, pos) || esc || repeat('\xAA'::BLOB, len - pos - 1)
       END AS b
FROM range(0, 81) l(len), range(0, 81) p(pos),
     (VALUES ('\x00'::BLOB), ('\x01'::BLOB), ('\x02'::BLOB)) e(esc)
WHERE pos <= len