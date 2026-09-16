SELECT count(*), min(step), max(step), count(*) FILTER (WHERE step <> 3600)
FROM (SELECT epoch(local - lag(local) OVER (PARTITION BY name, id ORDER BY ts)) AS step FROM converted)
WHERE step IS NOT NULL