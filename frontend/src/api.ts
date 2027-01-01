export interface AccountGroup {
  id: string
  name: string
}

export interface GroupOption extends AccountGroup {
  enabled: boolean
}

export interface AccountSummary {
  accountId: string
  name: string
  email: string | null
  planType: string | null
  groupIds?: string[]
  groups?: AccountGroup[]
  canRestore?: boolean
  enabled: boolean
}

export interface GroupsResponse {
  accounts: Record<string, Pick<Required<AccountSummary>, 'groupIds' | 'groups' | 'canRestore'>>
  groupOptions: GroupOption[]
  coolingGroupId: string
  groupsError: string | null
  groupsAvailable: boolean
  coolingAvailable: boolean
}

export interface MoveAccountResult {
  accountId: string
  groups: AccountGroup[]
  groupIds: string[]
  canRestore: boolean
  warning: string | null
}

export interface KeySummary {
  id: string
  name: string
  enabled: boolean
}

export interface BankModel {
  id: string
  displayName: string
  family: string
}

export interface BankInfo {
  schema: string
  builtAt: string
  methodName: string
  modelCount: number
  models: BankModel[]
  sourceRepository: string
  sourceCommit: string
  activeSource: 'embedded' | 'override' | string
  embeddedCommit: string
  updatedAtMs?: number | null
  sha256?: string | null
}

export interface BankCheckState {
  sourceCommit: string
  checkedAtMs: number
  latestCommit: string
}

export interface BankUpdateCheck {
  currentCommit: string
  embeddedCommit: string
  activeSource: string
  latestCommit: string
  latestDate: string | null
  latestMessage: string | null
  updateAvailable: boolean
  compareUrl: string
}

export type RunStatus = 'ready' | 'running' | 'paused' | 'completed' | 'stopped'
export type AttemptOutcome = 'accepted' | 'insufficient' | 'error'
export type OperatingPoint = 'default' | 'relaxed' | 'strict'

export interface Challenge {
  id: string
  round: number
  expectedCount: number
  prompt: string
}

export interface AttemptRecord {
  attempt: number
  round: number
  challengeId: string
  expectedCount: number
  parsedCount: number
  minimumCount: number
  outcome: AttemptOutcome
  requestId?: string | null
  responseModel?: string | null
  excerpt?: string | null
  excerptTruncated: boolean
  errorMessage?: string | null
  durationMs: number
  createdAtMs: number
}

export interface Thresholds {
  tauAbs: number
  domRival: number
  domU: number
}

export interface DecisionChecks {
  tauAbs: boolean
  domRival: boolean
  domU: boolean
}

export interface CandidateResult {
  modelId: string
  displayName: string
  family: string
  familyName: string
  probability: number
  inLibraryProbability: number
  conditionalProbability: number
  score: number
  profileSimilarity: number
}

export interface FamilyProbability {
  family: string
  displayName: string
  probability: number
}

export interface Diagnostic {
  index: number
  parsedNumbers: number
  minimumNumbers: number
  accepted: boolean
}

export interface Calibration {
  queries: string
  beta: number
  cvAccuracy: number | null
}

export interface Analysis {
  prediction: string
  predictionName: string
  probability: number
  inLibraryProbability: number
  decision: 'accept' | 'reject' | string
  acceptedModel: string | null
  acceptedModelName: string
  rejectReason: string | null
  rejectReasonZh: string | null
  unknownProbability: number
  knownTotalProbability: number
  runnerUpCandidate: string | null
  runnerUpProbability: number
  rivalDominanceRatio: number
  unknownDominanceRatio: number
  decisionChecks: DecisionChecks
  operatingPoint: string
  thresholds: Thresholds
  usedOutputs: number
  results: CandidateResult[]
  diagnostics: Diagnostic[]
  familyPrediction: string
  familyPredictionName: string
  familyProbability: number
  familyProbabilities: FamilyProbability[]
  calibration: Calibration
  method: string
}

export interface RunRecord {
  id: string
  slot: number
  status: RunStatus
  accountId: string
  accountLabel: string
  clientKeyId: string
  clientKeyName: string
  modelId: string
  operatingPoint: OperatingPoint | string
  reasoningEffort?: string
  bankCommit: string
  bankSource: string
  targetValid: number
  retryBudget: number
  retriesUsed: number
  currentRound: number
  challenges: Challenge[]
  attempts: AttemptRecord[]
  validSequences: number[][]
  analysis?: Analysis | null
  lastError?: string | null
  createdAtMs: number
  updatedAtMs: number
  finishedAtMs?: number | null
}

export interface PluginSettings {
  clientKeyId: string
  modelId: string
  reasoningEffort: string
  rounds: number
  concurrency: number
  operatingPoint: OperatingPoint
}

export interface Snapshot {
  accounts: AccountSummary[]
  keys: KeySummary[]
  bank: BankInfo
  lastUpdateCheck: BankCheckState | null
  runs: RunRecord[]
  settings?: PluginSettings | null
  settingsError?: string | null
  groupsAvailable?: boolean
  groupOptions?: GroupOption[]
  coolingGroupId?: string
  groupsError?: string | null
  coolingAvailable?: boolean
}

async function requestJson<T>(method: string, path: string, data?: unknown): Promise<T> {
  const bridge = window.codexProxyPlugin
  if (!bridge)
    throw new Error('未检测到宿主插件桥，请在 Codex Proxy RS 管理端打开此页面')
  const reply = await bridge.request({
    method,
    path,
    ...(data === undefined
      ? {}
      : { contentType: 'application/json', body: JSON.stringify(data) }),
  })
  let value: unknown
  try {
    value = JSON.parse(new TextDecoder().decode(reply.body))
  }
  catch {
    throw new Error('插件返回了无效 JSON')
  }
  if (reply.status < 200 || reply.status >= 300) {
    const message
      = value && typeof value === 'object' && 'error' in value
        && value.error && typeof value.error === 'object' && 'message' in value.error
        && typeof value.error.message === 'string'
        ? value.error.message
        : `插件请求失败（HTTP ${reply.status}）`
    throw new Error(message)
  }
  return value as T
}

export function fetchSnapshot(): Promise<Snapshot> {
  return requestJson<Snapshot>('GET', 'api/snapshot')
}

export async function fetchModels(clientKeyId: string): Promise<string[]> {
  const result = await requestJson<{ models: string[] }>('POST', 'api/models', { clientKeyId })
  return result.models
}

export function checkBankUpdate(): Promise<BankUpdateCheck> {
  return requestJson<BankUpdateCheck>('POST', 'api/bank/check-update', {})
}

export function updateBank(commit?: string): Promise<BankInfo> {
  return requestJson<BankInfo>('POST', 'api/bank/update', commit ? { commit } : {})
}

export function rollbackBank(): Promise<BankInfo> {
  return requestJson<BankInfo>('POST', 'api/bank/rollback', {})
}

export async function fetchRuns(): Promise<RunRecord[]> {
  const result = await requestJson<{ runs: RunRecord[] }>('GET', 'api/runs')
  return result.runs
}

export function startRun(params: {
  accountId: string
  clientKeyId: string
  modelId: string
  operatingPoint: OperatingPoint
  rounds: number
  reasoningEffort: string
}): Promise<RunRecord> {
  return requestJson<RunRecord>('POST', 'api/runs/start', params)
}

export function stepRun(runId: string): Promise<RunRecord> {
  return requestJson<RunRecord>('POST', 'api/runs/step', { runId })
}

export function pauseRun(runId: string): Promise<RunRecord> {
  return requestJson<RunRecord>('POST', 'api/runs/pause', { runId })
}

export function resumeRun(runId: string): Promise<RunRecord> {
  return requestJson<RunRecord>('POST', 'api/runs/resume', { runId })
}

export function stopRun(runId: string): Promise<RunRecord> {
  return requestJson<RunRecord>('POST', 'api/runs/stop', { runId })
}

export function deleteRun(runId: string): Promise<{ deleted: boolean }> {
  return requestJson<{ deleted: boolean }>('POST', 'api/runs/delete', { runId })
}

export function saveSettings(settings: PluginSettings): Promise<PluginSettings> {
  return requestJson<PluginSettings>('POST', 'api/settings', settings)
}

export function fetchGroups(): Promise<GroupsResponse> {
  return requestJson<GroupsResponse>('GET', 'api/groups')
}

export function saveCoolingConfig(coolingGroupId: string): Promise<{ coolingGroupId: string }> {
  return requestJson('POST', 'api/cooling/config', { coolingGroupId })
}

export function moveAccount(
  accountId: string,
  action: 'cool' | 'restore',
  coolingGroupId: string,
): Promise<MoveAccountResult> {
  return requestJson('POST', 'api/cooling/move', { accountId, action, coolingGroupId })
}
