SELECT count(*),
       count(*) FILTER (WHERE dayname(day) <> 'Sunday'),
       count(*) FILTER (WHERE starts_daylight_saving AND (month(day) <> 3 OR ((day(day) - 1) // 7) + 1 <> 2)),
       count(*) FILTER (WHERE NOT starts_daylight_saving AND (month(day) <> 11 OR ((day(day) - 1) // 7) + 1 <> 1))
FROM transitions('America/New_York')