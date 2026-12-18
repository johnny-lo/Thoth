export type ThothTask = {
  task_id: string
  title: string
  status: string
  risk: string
  runs: number
  any_heartbeat_stale: boolean
  updated_at: string
  repo: string
  live_run: ThothLiveRun | null
}

export type ThothLiveRun = {
  run_id: string
  role: string
  profile: string
  model: string
  status: string
}

export type ThothLogin = {
  profile_id: string
  login_name: string
}

export type ThothConfirm = {
  kind: 'cancel' | 'close' | 'again'
  task_id: string
  title: string
  repo: string
  run_id: string
  role: string
  profile: string
  model: string
  effort: string | null
  blocked: string | null
}

export type ThothWindow = {
  name: string
  used_percent: number
  resets_at: string | null
}

export type ThothProfile = {
  profile_id: string
  harness: string
  quota_state: string
  windows: ThothWindow[]
  plan_label?: string | null
}

export type ThothProblem = 'not_initialised' | 'not_found' | 'failed'

export type ThothEvent = {
  seq: number
  type: string
  detail: Record<string, unknown>
}

export type ThothCheck = {
  check_id: string
  status: 'pending' | 'stale'
}

export type ThothTable = {
  runs: number
  machines: number
  choicesRecent: number
  choicesRecentWithoutReason: number
  recentDays: number
}

export type ThothSnapshot = {
  tasks: ThothTask[]
  outsideRepo: boolean
  checks: ThothCheck[]
  table: ThothTable | null
  profiles: ThothProfile[]
  usageFailed: boolean
  logins: ThothLogin[]
  fetchedAt: number
  problem: ThothProblem | null
  problemText: string
}

export type ThothStep = {
  at: number
  kind: 'start' | 'message' | 'tool' | 'error' | 'note' | 'result'
  nested: boolean
  text: string
  tool: string | null
  action: 'read' | 'write' | 'edit' | 'run' | 'search' | 'other' | null
  target: string | null
  exit_code: number | null
  is_error: boolean | null
}

export type ThothWorker = {
  task_id: string
  run_id: string
  role: string
  profile: string
  model: string
  status: string
  heartbeat_stale: boolean
  worktree: string
  harness: string | null
  exists: boolean
  offset: number
  steps: ThothStep[]
  dropped: number
  problem: 'no_run' | 'status_failed' | 'transcript_failed' | null
  fetchedAt: number
}

declare module 'claude-code' {
  interface PluginState {
    thoth: {
      snapshot: ThothSnapshot | null
      project: string
      cursor: number | null
      titles: Record<string, string>
      watching: { task_id: string; title: string; repo: string } | null
      worker: ThothWorker | null
      confirming: ThothConfirm | null
    }
  }
}
