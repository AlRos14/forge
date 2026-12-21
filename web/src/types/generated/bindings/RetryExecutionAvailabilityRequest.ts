// Generated from crates/api-types/src/execution.rs; regenerate with api-types export_typescript.

export type RetryExecutionAvailabilityRequest = {
  expected_task_version: number
  expected_lifecycle_version: number
  expected_work_unit_version: number
  idempotency_key: string
}
