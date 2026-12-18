INSERT INTO usage_keys_daily (day,key,requests,errors,input,output,ms)
VALUES (?,?,1,?,?,?,?)
ON CONFLICT(day,key) DO UPDATE SET
    requests=requests+1,
    errors=errors+excluded.errors,
    input=input+excluded.input,
    output=output+excluded.output,
    ms=ms+excluded.ms
