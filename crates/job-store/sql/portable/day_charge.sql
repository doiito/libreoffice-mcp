UPDATE llm_days SET charged = ?,
    over_budget = CASE WHEN over_budget <> 0 OR ? > token_limit THEN 1 ELSE 0 END,
    updated_at = ? WHERE tenant = ? AND day = ?
