SELECT (time/?1)*?1 h, COUNT(*),
       SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END),
       COALESCE(SUM(input), 0),
       COALESCE(SUM(output), 0),
       COALESCE(SUM(ms), 0)
FROM requests
WHERE time>?2 AND time<=?3
GROUP BY time/?1
ORDER BY h
