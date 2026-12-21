UPDATE twentyq_state_origin SET binary_storage = 1, scope_keys_checked = 1
WHERE singleton = 1 AND scope_keys_checked = 0
