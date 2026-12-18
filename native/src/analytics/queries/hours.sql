SELECT hour*3600000 AS stamp, requests, errors, input, output, ms
FROM usage_hourly
WHERE hour>=? AND hour<?
UNION ALL SELECT time/3600000*3600000, COUNT(*),
       SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END),
       COALESCE(SUM(input), 0),
       COALESCE(SUM(output), 0),
       COALESCE(SUM(ms), 0)
FROM requests
WHERE (time>? AND time<?) OR (time>=? AND time<=?)
GROUP BY time/3600000
ORDER BY stamp
