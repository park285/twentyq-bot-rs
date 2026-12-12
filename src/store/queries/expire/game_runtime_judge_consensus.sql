DELETE FROM game_runtime_judge_consensus
WHERE (id) IN (
    SELECT id FROM game_runtime_judge_consensus
    WHERE expires_at <= ?1
    ORDER BY expires_at LIMIT ?2
)
