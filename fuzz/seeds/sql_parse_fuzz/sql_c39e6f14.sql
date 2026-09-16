select event_date, prd.ad_stats_v.country
FROM prd.ad_stats_v
GROUP by event_date, prd.ad_stats_v.country