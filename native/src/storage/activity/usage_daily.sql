INSERT INTO usage_daily (day,model,route,requests,errors,input,output,ms)
VALUES (?,?,?,?,?,?,?,?)
ON CONFLICT(day,model,route) DO UPDATE SET
    requests=requests+excluded.requests,
    errors=errors+excluded.errors,
    input=input+excluded.input,
    output=output+excluded.output,
    ms=ms+excluded.ms
