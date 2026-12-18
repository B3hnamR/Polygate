INSERT INTO usage_hourly (hour,requests,errors,input,output,ms)
SELECT time/3600000,
       COUNT(*),
       SUM(CASE WHEN status>=400 THEN 1 ELSE 0 END),
       COALESCE(SUM(input),0),
       COALESCE(SUM(output),0),
       COALESCE(SUM(ms),0)
FROM requests WHERE time>=?
GROUP BY time/3600000
      ON CONFLICT(hour) DO UPDATE SET requests=excluded.requests, errors=excluded.errors, input=excluded.input, output=excluded.output, ms=excluded.ms
      WHERE excluded.requests > usage_hourly.requests;
