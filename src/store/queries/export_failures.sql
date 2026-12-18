SELECT failure FROM game_replay_failures
WHERE expires_at > ?1
ORDER BY expires_at, id
