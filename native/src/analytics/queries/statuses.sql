SELECT status, COUNT(*) n
FROM requests
WHERE time>? AND time<=?
GROUP BY status
ORDER BY n DESC
LIMIT 8
