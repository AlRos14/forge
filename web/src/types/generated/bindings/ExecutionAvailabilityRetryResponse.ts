// Generated from crates/api-types/src/execution.rs; regenerate with api-types export_typescript.

export type ExecutionAvailabilityRetryResponse = {
  execution_id: string
  work_unit_id: string | null
  work_unit_version: number | null
  task_version: number
  lifecycle_version: number
  can_retry_now: boolean
  is_current_failure: boolean
  retry_at: string | null
  reason: string | null
}
