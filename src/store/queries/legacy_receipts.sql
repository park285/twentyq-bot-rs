SELECT legacy_receipts_through IS NOT NULL AND legacy_receipts_through >= ?1
FROM twentyq_state_origin WHERE singleton = 1
