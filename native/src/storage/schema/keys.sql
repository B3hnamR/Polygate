INSERT INTO usage_keys_daily (day,key,requests,errors,input,output,ms)
SELECT time/86400000, COALESCE(keyId,''),
       COUNT(*),
       SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END),
       COALESCE(SUM(input),0),
       COALESCE(SUM(output),0),
       COALESCE(SUM(ms),0)
FROM requests
GROUP BY time/86400000, COALESCE(keyId,'');
