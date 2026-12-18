INSERT INTO usage_accounts_daily (day,account,requests,errors,input,output,ms)
SELECT time/86400000, COALESCE(accountId,''),
       COUNT(*),
       SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END),
       COALESCE(SUM(input),0),
       COALESCE(SUM(output),0),
       COALESCE(SUM(ms),0)
FROM requests
WHERE accountId IS NOT NULL AND accountId<>''
GROUP BY time/86400000, COALESCE(accountId,'');
