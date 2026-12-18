SELECT status,
       coalesce(error, ''),
       coalesce(model, ''), time
FROM requests
WHERE time>? AND time<=? AND status>=400 AND status<>499
ORDER BY time DESC
LIMIT 5000
