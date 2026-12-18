SELECT day,
       SUM(requests),
       SUM(errors),
       SUM(input),
       SUM(output)
FROM usage_daily
WHERE day>=?
GROUP BY day
