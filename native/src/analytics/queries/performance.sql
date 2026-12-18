SELECT time/60000 slot, COUNT(*),
       COALESCE(AVG(ms), 0.0),
       SUM(CASE WHEN output>0 AND ms>0 THEN output ELSE 0 END),
       SUM(CASE WHEN output>0 AND ms>0 THEN ms ELSE 0 END)
FROM requests
WHERE time>=? AND time<=? AND status BETWEEN 200 AND 299
GROUP BY slot
