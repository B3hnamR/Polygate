INSERT INTO usage_accounts_daily (day,account,requests,errors,input,output,ms)
VALUES (?,?,1,?,?,?,?)
ON CONFLICT(day,account) DO UPDATE SET
    requests=requests+1,
    errors=errors+excluded.errors,
    input=input+excluded.input,
    output=output+excluded.output,
    ms=ms+excluded.ms
