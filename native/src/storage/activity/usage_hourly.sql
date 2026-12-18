INSERT INTO usage_hourly (hour,requests,errors,input,output,ms)
VALUES (?,1,?,?,?,?)
ON CONFLICT(hour) DO UPDATE SET
    requests=requests+1,
    errors=errors+excluded.errors,
    input=input+excluded.input,
    output=output+excluded.output,
    ms=ms+excluded.ms
