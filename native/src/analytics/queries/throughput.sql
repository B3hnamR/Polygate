SELECT coalesce(SUM(output), 0),
       coalesce(SUM(ms), 0)
FROM requests
WHERE time>? AND time<=? AND status<400 AND output>0
