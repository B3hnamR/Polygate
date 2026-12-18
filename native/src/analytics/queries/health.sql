SELECT provider, (minute-?)/60 slot, COUNT(*),
       SUM(up)
FROM (
    SELECT provider, time/60000 minute,
       MAX(CASE WHEN status BETWEEN 200 AND 299 THEN 1 ELSE 0 END) up
    FROM requests
    WHERE time>=? AND time<=? AND provider<>'' AND status<>499 AND (status BETWEEN 200 AND 299 OR fault=1)
    GROUP BY provider, minute
)
GROUP BY provider, slot
