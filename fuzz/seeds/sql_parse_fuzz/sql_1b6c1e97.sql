SELECT str, 
  REGEXP_EXTRACT_ALL(str,'ab*cd') AS matched
FROM (
  VALUES ('acd'), ('abcd'), ('abcdacd'), ('abbcd'), ('abbbcd'), ('ab1cd')
) AS t(str)