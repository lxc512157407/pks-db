create table cal_last_13 as(
	select * from calendar where yyyyww in (SELECT yyyyww
	FROM calendar)
)