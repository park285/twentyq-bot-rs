UPDATE twentyq_state_origin SET legacy_receipts_through = NULL
WHERE legacy_receipts_through IS NOT NULL
  AND NOT EXISTS (SELECT 1 FROM game_completion_stats_events WHERE recorded_at <= legacy_receipts_through)
  AND NOT EXISTS (SELECT 1 FROM game_completion_analytics_events WHERE recorded_at <= legacy_receipts_through)
  AND NOT EXISTS (SELECT 1 FROM game_sessions WHERE completed_at <= legacy_receipts_through)
  AND NOT EXISTS (SELECT 1 FROM game_logs WHERE completed_at <= legacy_receipts_through)
