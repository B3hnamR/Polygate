SELECT coalesce(provider, ''), route, COUNT(*)
FROM requests
WHERE time>? AND time<=? AND route<>''
GROUP BY provider, route
LIMIT 500
