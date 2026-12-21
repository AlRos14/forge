-- Terminal recovery starts with live wakes, without reading historical events.
CREATE INDEX idx_orchestrator_wake_active_recovery
    ON orchestrator_wake(state, id, current_attempt, task_id)
    WHERE state IN ('leased', 'start_requested', 'running', 'uncertain');
