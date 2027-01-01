<script setup lang="ts">
import type { AccountSummary, BankUpdateCheck, OperatingPoint, PluginSettings, RunRecord, Snapshot } from './api'
import { ZButton, ZConfigProvider, ZEmpty, ZInput, ZPagination, ZSelect, ZTabPane, ZTabs, ZTag } from '@codex-proxy/ui'
import { zhHans } from '@codex-proxy/ui/locale'
import { computed, onBeforeUnmount, onMounted, shallowRef, watch, watchEffect } from 'vue'
import {
  checkBankUpdate,
  fetchGroups,
  fetchModels,
  fetchRuns,
  fetchSnapshot,
  moveAccount,
  rollbackBank,
  saveCoolingConfig,
  saveSettings,
  startRun,
  stepRun,
  stopRun,
  updateBank,
} from './api'
import RunReport from './components/RunReport.vue'
import { accountGroups, collator, groupLabel, groupName, modelMatches, planLabel } from './table'
import type { ResultLabel } from './table'

type RowPhase = 'idle' | 'queued' | 'running' | 'completed' | 'stopped' | 'failed'

interface RowState {
  phase: RowPhase
  runId?: string
  done?: number
  total?: number
  error?: string
}

const snapshot = shallowRef<Snapshot | null>(null)
const loading = shallowRef(true)
const error = shallowRef('')

const clientKeyId = shallowRef('')
const modelId = shallowRef('')
const rounds = shallowRef(3)
const concurrency = shallowRef(3)
const operatingPoint = shallowRef<OperatingPoint>('default')
const reasoningEffort = shallowRef('low')
const models = shallowRef<string[]>([])
const modelsLoading = shallowRef(false)
let modelSequence = 0

const runs = shallowRef<RunRecord[]>([])
const selectedIds = shallowRef<string[]>([])
const rowStates = shallowRef<Record<string, RowState>>({})
const batchRunning = shallowRef(false)
const singleRunningIds = shallowRef<string[]>([])
const nowMs = shallowRef(Date.now())
let clockTimer: ReturnType<typeof setInterval> | undefined
const stopRequested = shallowRef(false)
const detailAccountId = shallowRef<string | null>(null)

const checkingUpdate = shallowRef(false)
const updatingBank = shallowRef(false)
const rollingBackBank = shallowRef(false)
const updateCheck = shallowRef<BankUpdateCheck | null>(null)
const bankNotice = shallowRef('')
const updateError = shallowRef('')
const activeTab = shallowRef<string | number>('test')

const roundOptions = [1, 2, 3, 4, 5].map(value => ({ label: String(value), value }))
const concurrencyOptions = Array.from({ length: 10 }, (_, i) => ({ label: String(i + 1), value: i + 1 }))
const reasoningEffortOptions = [
  { label: '无', value: 'none' },
  { label: '最低', value: 'minimal' },
  { label: '低', value: 'low' },
  { label: '中', value: 'medium' },
  { label: '高', value: 'high' },
  { label: '极高', value: 'xhigh' },
]
const operatingPointOptions = [
  { label: '默认', value: 'default' },
  { label: '宽松', value: 'relaxed' },
  { label: '严格', value: 'strict' },
]

const accounts = computed(() => snapshot.value?.accounts ?? [])
const enabledAccounts = computed(() => accounts.value.filter(account => account.enabled))
const pageSize = shallowRef(20)
const currentPage = shallowRef(1)
const selectAllBox = shallowRef<HTMLInputElement | null>(null)
const keyOptions = computed(() =>
  (snapshot.value?.keys ?? []).map(key => ({
    label: key.name,
    value: key.id,
    disabled: !key.enabled,
    description: key.enabled ? undefined : '已停用',
  })),
)
const modelOptions = computed(() => models.value.map(model => ({ label: model, value: model })))
const bank = computed(() => snapshot.value?.bank ?? null)

const latestByAccount = computed(() => {
  const map = new Map<string, RunRecord>()
  for (const run of runs.value) {
    const prev = map.get(run.accountId)
    if (!prev || run.updatedAtMs >= prev.updatedAtMs)
      map.set(run.accountId, run)
  }
  return map
})

const selectedCount = computed(() => selectedIds.value.length)
const pageSelectedEnabledCount = computed(() =>
  pageEnabledAccounts.value.filter(account => selectedIds.value.includes(account.accountId)).length,
)
const allPageSelected = computed(() =>
  pageEnabledAccounts.value.length > 0
  && pageSelectedEnabledCount.value === pageEnabledAccounts.value.length,
)
const pageIndeterminate = computed(() =>
  pageSelectedEnabledCount.value > 0 && !allPageSelected.value,
)
const anySingleRunning = computed(() => singleRunningIds.value.length > 0)
const canStart = computed(() =>
  movingAccountIds.value.length === 0
  && !loading.value
  && !batchRunning.value
  && !anySingleRunning.value
  && !modelsLoading.value
  && selectedCount.value > 0
  && Boolean(clientKeyId.value && modelId.value),
)

const progressText = computed(() => {
  if (!batchRunning.value && selectedCount.value === 0)
    return ''
  const ids = Object.keys(rowStates.value)
  if (ids.length === 0)
    return ''
  const finished = ids.filter((id) => {
    const phase = rowStates.value[id]?.phase
    return phase === 'completed' || phase === 'stopped' || phase === 'failed'
  }).length
  return `${finished}/${ids.length}`
})

const detailRun = computed(() => {
  const id = detailAccountId.value
  if (!id)
    return null
  const state = rowStates.value[id]
  if (state?.runId) {
    const byId = runs.value.find(run => run.id === state.runId)
    if (byId)
      return byId
  }
  return latestByAccount.value.get(id) ?? null
})

function accountLabel(account: { name: string, email: string | null }): string {
  return account.email?.trim() || account.name
}

function setRow(accountId: string, state: RowState) {
  rowStates.value = { ...rowStates.value, [accountId]: state }
}

function upsertRun(updated: RunRecord) {
  const next = runs.value.filter(run => run.id !== updated.id && run.slot !== updated.slot)
  next.unshift(updated)
  runs.value = next
}

function toggleAccount(accountId: string, checked: boolean) {
  if (batchRunning.value)
    return
  const set = new Set(selectedIds.value)
  if (checked)
    set.add(accountId)
  else
    set.delete(accountId)
  selectedIds.value = [...set]
}

function toggleAll(checked: boolean) {
  if (batchRunning.value)
    return
  const pageIds = new Set(pageEnabledAccounts.value.map(account => account.accountId))
  const next = new Set(selectedIds.value)
  for (const id of pageIds) {
    if (checked)
      next.add(id)
    else
      next.delete(id)
  }
  selectedIds.value = [...next]
}

function clearSelection() {
  if (batchRunning.value)
    return
  selectedIds.value = []
}

function onPageChange(page: number) {
  currentPage.value = page
}

function onPageSizeChange(size: number) {
  pageSize.value = size
  currentPage.value = 1
}

watch([accounts, pageSize], () => {
  if (currentPage.value > pageCount.value)
    currentPage.value = pageCount.value
  if (currentPage.value < 1)
    currentPage.value = 1
})

watchEffect(() => {
  if (selectAllBox.value)
    selectAllBox.value.indeterminate = pageIndeterminate.value
})

function statusText(accountId: string): string {
  const state = rowStates.value[accountId]
  if (state) {
    switch (state.phase) {
      case 'queued': return '排队中'
      case 'running': return `测试中 ${state.done ?? 0}/${state.total ?? rounds.value}`
      case 'completed': return '已完成'
      case 'stopped': return '已停止'
      case 'failed': return '失败'
      default: return '未测试'
    }
  }
  const run = latestByAccount.value.get(accountId)
  if (!run)
    return '未测试'
  if (run.status === 'completed')
    return '已完成'
  if (run.status === 'stopped')
    return '已停止'
  if (run.status === 'paused' || run.status === 'running' || run.status === 'ready')
    return '未完成'
  return '未测试'
}

function statusType(accountId: string): 'primary' | 'warning' | 'success' | 'info' | 'danger' | 'default' {
  const text = statusText(accountId)
  if (text.startsWith('测试中') || text === '排队中')
    return 'primary'
  if (text === '已完成')
    return 'success'
  if (text === '失败')
    return 'danger'
  if (text === '已停止' || text === '未完成')
    return 'warning'
  return 'default'
}

function resultText(accountId: string): ResultLabel {
  const state = rowStates.value[accountId]
  if (state && (state.phase === 'failed' || state.phase === 'stopped' || state.phase === 'running' || state.phase === 'queued'))
    return '—'
  const run = state?.runId
    ? runs.value.find(item => item.id === state.runId) ?? latestByAccount.value.get(accountId)
    : latestByAccount.value.get(accountId)
  if (!run || run.status !== 'completed')
    return '—'
  const analysis = run.analysis
  if (!analysis || analysis.decision !== 'accept' || (!analysis.acceptedModel && !analysis.acceptedModelName))
    return '—'
  return modelMatches(run, analysis, bank.value?.models ?? []) ? '未降智' : '降智'
}

function lastTestMs(accountId: string): number | null {
  const run = latestByAccount.value.get(accountId)
  if (!run)
    return null
  return run.finishedAtMs ?? run.updatedAtMs
}

function lastTestRelative(accountId: string): string {
  const ms = lastTestMs(accountId)
  if (ms == null)
    return '—'
  const diffMin = Math.floor(Math.max(0, nowMs.value - ms) / 60000)
  if (diffMin < 1)
    return '刚刚'
  if (diffMin < 60)
    return `${diffMin}分钟前`
  return `${Math.floor(diffMin / 60)}小时前`
}

function lastTestExact(accountId: string): string | undefined {
  const ms = lastTestMs(accountId)
  return ms == null ? undefined : formatTime(ms)
}

function isRowBusy(accountId: string): boolean {
  if (singleRunningIds.value.includes(accountId))
    return true
  const phase = rowStates.value[accountId]?.phase
  return phase === 'queued' || phase === 'running'
}

function canTestAccount(account: { accountId: string, enabled: boolean }): boolean {
  return account.enabled
    && !movingAccountIds.value.includes(account.accountId)
    && !loading.value
    && !modelsLoading.value
    && !batchRunning.value
    && Boolean(clientKeyId.value && modelId.value)
    && !isRowBusy(account.accountId)
}

function hasDetail(accountId: string): boolean {
  return Boolean(latestByAccount.value.get(accountId) || rowStates.value[accountId]?.runId || rowStates.value[accountId]?.error)
}

const coolingGroupId = computed(() => snapshot.value?.coolingGroupId ?? '')
const coolingSaving = shallowRef(false)
const coolingSaved = shallowRef(false)
const movingAccountIds = shallowRef<string[]>([])
const groupsNotice = shallowRef('')

const coolingOptions = computed(() => {
  const groups = snapshot.value?.groupOptions ?? []
  const options: { label: string, value: string, disabled?: boolean }[] = [
    { label: '未设置', value: 'none' },
    ...groups.map(group => ({
      label: `${group.name || group.id}${group.enabled ? '' : '（已停用）'}`,
      value: `group:${group.id}`,
      disabled: !group.enabled,
    })),
  ]
  const current = coolingGroupId.value
  if (current && !groups.some(group => group.id === current))
    options.push({ label: `${current}（不可用）`, value: `group:${current}`, disabled: true })
  return options
})

const coolingSelection = computed({
  get: () => coolingGroupId.value ? `group:${coolingGroupId.value}` : 'none',
  set: (value: string) => {
    void changeCoolingGroup(value === 'none' ? '' : value.replace(/^group:/, ''))
  },
})

async function changeCoolingGroup(id: string) {
  if (!snapshot.value || coolingSaving.value || movingAccountIds.value.length > 0 || id === coolingGroupId.value)
    return
  coolingSaving.value = true
  coolingSaved.value = false
  error.value = ''
  try {
    const result = await saveCoolingConfig(id)
    if (snapshot.value)
      snapshot.value = { ...snapshot.value, coolingGroupId: result.coolingGroupId }
    coolingSaved.value = true
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : '保存降智冷却分组失败'
  }
  finally {
    coolingSaving.value = false
  }
}

function showsRestore(account: AccountSummary): boolean {
  return Boolean(account.canRestore)
    || Boolean(coolingGroupId.value && accountGroups(account).includes(coolingGroupId.value))
}

function coolingDisabled(account: AccountSummary): boolean {
  const selected = (snapshot.value?.groupOptions ?? []).find(group => group.id === coolingGroupId.value)
  return !coolingGroupId.value
    || !snapshot.value?.coolingAvailable
    || loading.value
    || coolingSaving.value
    || movingAccountIds.value.length > 0
    || isRowBusy(account.accountId)
    || (!showsRestore(account) && (!selected || !selected.enabled))
}

function coolingTitle(account: AccountSummary): string {
  if (!coolingGroupId.value)
    return '请先在“设置”中选择降智冷却分组'
  if (showsRestore(account))
    return account.canRestore ? '恢复到移入前保存的原分组' : '没有保存该账号的原分组，无法恢复'
  const selected = (snapshot.value?.groupOptions ?? []).find(group => group.id === coolingGroupId.value)
  return selected ? `将账号移入「${selected.name || selected.id}」，替换当前全部分组；原分组会先保存` : '降智冷却分组不可用'
}

async function refreshGroups() {
  const data = await fetchGroups()
  if (!snapshot.value)
    return
  snapshot.value = {
    ...snapshot.value,
    accounts: snapshot.value.accounts.map((account) => {
      const group = data.accounts[account.accountId]
      return {
        ...account,
        groupIds: group?.groupIds ?? [],
        groups: group?.groups ?? [],
        canRestore: group?.canRestore ?? false,
      }
    }),
    groupOptions: data.groupOptions,
    coolingGroupId: data.coolingGroupId,
    groupsError: data.groupsError,
    groupsAvailable: data.groupsAvailable,
    coolingAvailable: data.coolingAvailable,
  }
}

async function onCoolingAction(accountId: string) {
  const account = accounts.value.find(item => item.accountId === accountId)
  if (!account || coolingDisabled(account))
    return
  const action = showsRestore(account) ? 'restore' : 'cool'
  movingAccountIds.value = [...movingAccountIds.value, accountId]
  error.value = ''
  groupsNotice.value = ''
  try {
    const result = await moveAccount(accountId, action, coolingGroupId.value)
    if (snapshot.value) {
      snapshot.value = {
        ...snapshot.value,
        accounts: snapshot.value.accounts.map(item => item.accountId === accountId
          ? { ...item, groups: result.groups, groupIds: result.groupIds, canRestore: result.canRestore }
          : item),
      }
    }
    groupsNotice.value = result.warning ?? ''
  }
  catch (cause) {
    const message = cause instanceof Error ? cause.message : '修改账号分组失败'
    try {
      await refreshGroups()
      error.value = message
    }
    catch (refreshCause) {
      const refreshMessage = refreshCause instanceof Error ? refreshCause.message : '读取分组失败'
      error.value = `${message}；刷新分组失败：${refreshMessage}`
    }
  }
  finally {
    movingAccountIds.value = movingAccountIds.value.filter(id => id !== accountId)
  }
}

type SortKey = 'account' | 'plan' | 'group' | 'status' | 'result' | 'time'
const sortableColumns: { key: SortKey, label: string }[] = [
  { key: 'account', label: '账号' },
  { key: 'plan', label: '套餐' },
  { key: 'group', label: '分组' },
  { key: 'status', label: '测试状态' },
  { key: 'result', label: '测试结果' },
  { key: 'time', label: '上一次测试时间' },
]
const sortKey = shallowRef<SortKey | null>(null)
const sortDirection = shallowRef<'asc' | 'desc'>('asc')
const accountFilter = shallowRef('')
const planFilter = shallowRef('all')
const groupFilter = shallowRef('all')
const resultFilter = shallowRef<'all' | ResultLabel>('all')

function uniqueSorted(values: string[]): string[] {
  return [...new Set(values)].sort((a, b) => {
    if (a === '—' && b !== '—')
      return 1
    if (b === '—' && a !== '—')
      return -1
    return collator.compare(a, b)
  })
}

const planFilterOptions = computed(() => [
  { label: '全部', value: 'all' },
  ...uniqueSorted(accounts.value.map(planLabel)).map(value => ({
    label: value,
    value: value === '—' ? 'missing' : `value:${value}`,
  })),
])
const groupFilterOptions = computed(() => {
  const names = new Map<string, string>()
  for (const account of accounts.value) {
    for (const id of accountGroups(account))
      names.set(id, groupName(account, id))
  }
  const ids = [...names.keys()].sort((a, b) =>
    collator.compare(names.get(a) ?? a, names.get(b) ?? b) || collator.compare(a, b),
  )
  const options = [
    { label: '全部', value: 'all' },
    ...ids.map(value => ({ label: names.get(value) || value, value: `value:${value}` })),
  ]
  if (accounts.value.some(account => accountGroups(account).length === 0))
    options.push({ label: '—', value: 'missing' })
  return options
})
const resultFilterOptions: { label: string, value: 'all' | ResultLabel }[] = [
  { label: '全部', value: 'all' },
  { label: '未降智', value: '未降智' },
  { label: '降智', value: '降智' },
  { label: '—', value: '—' },
]
const hasFilters = computed(() =>
  Boolean(accountFilter.value.trim())
  || planFilter.value !== 'all'
  || groupFilter.value !== 'all'
  || resultFilter.value !== 'all',
)

function resetFilters() {
  accountFilter.value = ''
  planFilter.value = 'all'
  groupFilter.value = 'all'
  resultFilter.value = 'all'
}

const statusOrder = ['未测试', '排队中', '测试中', '已完成', '未完成', '已停止', '失败']
const resultOrder: Record<ResultLabel, number> = { 未降智: 0, 降智: 1, '—': 2 }

function statusRank(accountId: string): number {
  const text = statusText(accountId)
  if (text.startsWith('测试中'))
    return statusOrder.indexOf('测试中')
  return statusOrder.indexOf(text)
}

function compareText(a: string, b: string, direction: number): number {
  if (a === b)
    return 0
  if (a === '—')
    return 1
  if (b === '—')
    return -1
  return direction * collator.compare(a, b)
}

function compareAccounts(a: AccountSummary, b: AccountSummary, key: SortKey): number {
  const direction = sortDirection.value === 'asc' ? 1 : -1
  switch (key) {
    case 'account':
      return direction * collator.compare(accountLabel(a), accountLabel(b))
        || collator.compare(a.accountId, b.accountId)
    case 'plan':
      return compareText(planLabel(a), planLabel(b), direction)
    case 'group':
      return compareText(groupLabel(a), groupLabel(b), direction)
    case 'status': {
      const diff = statusRank(a.accountId) - statusRank(b.accountId)
      if (diff)
        return direction * diff
      return direction * collator.compare(statusText(a.accountId), statusText(b.accountId))
    }
    case 'result': {
      const ra = resultText(a.accountId)
      const rb = resultText(b.accountId)
      if (ra === rb)
        return 0
      if (ra === '—')
        return 1
      if (rb === '—')
        return -1
      return direction * (resultOrder[ra] - resultOrder[rb])
    }
    case 'time': {
      const ta = lastTestMs(a.accountId)
      const tb = lastTestMs(b.accountId)
      if (ta === tb)
        return 0
      if (ta == null)
        return 1
      if (tb == null)
        return -1
      return direction * (ta - tb)
    }
  }
}

const filteredAccounts = computed(() => {
  const keyword = accountFilter.value.trim().toLowerCase()
  const list = accounts.value.filter((account) => {
    if (keyword && ![account.name, account.email ?? '', account.accountId]
      .some(value => value.toLowerCase().includes(keyword)))
      return false
    if (planFilter.value !== 'all') {
      const plan = planLabel(account)
      const expected = plan === '—' ? 'missing' : `value:${plan}`
      if (expected !== planFilter.value)
        return false
    }
    if (groupFilter.value !== 'all') {
      const groups = accountGroups(account)
      if (groupFilter.value === 'missing') {
        if (groups.length)
          return false
      }
      else if (!groups.some(group => `value:${group}` === groupFilter.value)) {
        return false
      }
    }
    if (resultFilter.value !== 'all' && resultText(account.accountId) !== resultFilter.value)
      return false
    return true
  })
  const key = sortKey.value
  if (key)
    list.sort((a, b) => compareAccounts(a, b, key))
  return list
})

const pageCount = computed(() => Math.max(1, Math.ceil(filteredAccounts.value.length / pageSize.value)))
const pageAccounts = computed(() => {
  const page = Math.min(currentPage.value, pageCount.value)
  const start = (page - 1) * pageSize.value
  return filteredAccounts.value.slice(start, start + pageSize.value)
})
const pageEnabledAccounts = computed(() => pageAccounts.value.filter(account => account.enabled))

function toggleSort(key: SortKey) {
  if (sortKey.value === key) {
    sortDirection.value = sortDirection.value === 'asc' ? 'desc' : 'asc'
  }
  else {
    sortKey.value = key
    sortDirection.value = 'asc'
  }
  currentPage.value = 1
}

function ariaSort(key: SortKey): 'none' | 'ascending' | 'descending' {
  if (sortKey.value !== key)
    return 'none'
  return sortDirection.value === 'asc' ? 'ascending' : 'descending'
}

watch([accountFilter, planFilter, groupFilter, resultFilter], () => {
  currentPage.value = 1
})

watch(pageCount, (count) => {
  if (currentPage.value > count)
    currentPage.value = count
})

let settingsInitialized = false
let settingsWritable = false
let suppressingSettingsSave = false
let restoringInitialModel = false
let preferredModel: { keyId: string, modelId: string } | null = null
let settingsDirty = false
let saveLoop: Promise<void> | null = null
const settingsSaveError = shallowRef('')
const settingsLoadError = shallowRef('')
const settingsSaveStatus = shallowRef('')

function currentSettings(): PluginSettings {
  return {
    clientKeyId: clientKeyId.value,
    modelId: modelId.value,
    reasoningEffort: reasoningEffort.value,
    rounds: rounds.value,
    concurrency: concurrency.value,
    operatingPoint: operatingPoint.value,
  }
}

function scheduleSettingsSave() {
  if (!settingsInitialized || !settingsWritable)
    return
  settingsDirty = true
  startSettingsSave()
}

function startSettingsSave() {
  if (saveLoop)
    return
  saveLoop = Promise.resolve().then(async () => {
    try {
      while (settingsDirty) {
        if (modelsLoading.value || restoringInitialModel)
          break
        settingsDirty = false
        settingsSaveStatus.value = '正在保存…'
        try {
          await saveSettings(currentSettings())
          settingsSaveError.value = ''
          settingsSaveStatus.value = '已自动保存'
        }
        catch (cause) {
          settingsSaveError.value = cause instanceof Error ? cause.message : '保存设置失败'
          settingsSaveStatus.value = ''
          if (!settingsDirty)
            break
        }
      }
    }
    finally {
      saveLoop = null
    }
  })
}

watch(
  [clientKeyId, modelId, reasoningEffort, rounds, concurrency, operatingPoint],
  (next, previous) => {
    if (!settingsInitialized || suppressingSettingsSave)
      return
    if (next[0] !== previous[0]) {
      modelsLoading.value = Boolean(next[0])
      // 用户在初始模型加载期间切换 Key，以用户的新选择为准。
      if (restoringInitialModel) {
        restoringInitialModel = false
        preferredModel = null
      }
    }
    if (!settingsWritable)
      return
    if (restoringInitialModel) {
      // 初始恢复模型期间，只记录用户对其他设置的修改。
      const otherChanged = next.slice(2).some((value, index) => value !== previous[index + 2])
      if (otherChanged)
        settingsDirty = true
      return
    }
    scheduleSettingsSave()
  },
  { flush: 'sync' },
)

async function loadSnapshot() {
  loading.value = true
  error.value = ''
  try {
    const data = await fetchSnapshot()
    snapshot.value = data
    if (!batchRunning.value)
      runs.value = data.runs ?? []
    const enabled = new Set(data.accounts.filter(account => account.enabled).map(account => account.accountId))
    selectedIds.value = selectedIds.value.filter(id => enabled.has(id))

    if (!settingsInitialized || (!settingsWritable && !data.settingsError)) {
      suppressingSettingsSave = true
      try {
        settingsLoadError.value = data.settingsError ?? ''
        const saved = data.settingsError ? null : data.settings ?? null
        if (saved) {
          if (roundOptions.some(option => option.value === saved.rounds))
            rounds.value = saved.rounds
          if (concurrencyOptions.some(option => option.value === saved.concurrency))
            concurrency.value = saved.concurrency
          if (reasoningEffortOptions.some(option => option.value === saved.reasoningEffort))
            reasoningEffort.value = saved.reasoningEffort
          if (operatingPointOptions.some(option => option.value === saved.operatingPoint))
            operatingPoint.value = saved.operatingPoint
        }
        const restoredKey = saved
          ? data.keys.find(key => key.id === saved.clientKeyId && key.enabled)
          : undefined
        const chosenKey = restoredKey?.id ?? data.keys.find(key => key.enabled)?.id ?? ''
        const previousKey = clientKeyId.value
        if (saved?.modelId && chosenKey) {
          if (previousKey === chosenKey) {
            // 同一 Key 不会再次触发模型加载；直接从已加载列表恢复。
            modelId.value = models.value.includes(saved.modelId) ? saved.modelId : (models.value[0] ?? '')
            if (modelsLoading.value)
              preferredModel = { keyId: chosenKey, modelId: saved.modelId }
          }
          else {
            preferredModel = { keyId: chosenKey, modelId: saved.modelId }
          }
        }
        if (previousKey !== chosenKey) {
          restoringInitialModel = Boolean(chosenKey)
          if (chosenKey)
            modelsLoading.value = true
          clientKeyId.value = chosenKey
        }
        else if (!chosenKey) {
          clientKeyId.value = ''
        }
        settingsInitialized = true
        settingsWritable = !data.settingsError
      }
      finally {
        suppressingSettingsSave = false
      }
    }
    else if (!clientKeyId.value || !data.keys.some(key => key.id === clientKeyId.value && key.enabled)) {
      clientKeyId.value = data.keys.find(key => key.enabled)?.id ?? ''
    }
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : '读取插件数据失败'
  }
  finally {
    loading.value = false
  }
}

async function refreshRuns() {
  try {
    runs.value = await fetchRuns()
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : '刷新结果失败'
  }
}

watch(clientKeyId, async (keyId) => {
  const seq = ++modelSequence
  models.value = []
  modelId.value = ''
  if (!keyId) {
    preferredModel = null
    modelsLoading.value = false
    restoringInitialModel = false
    if (settingsDirty)
      startSettingsSave()
    return
  }
  modelsLoading.value = true
  try {
    const list = await fetchModels(keyId)
    if (seq === modelSequence) {
      models.value = list
      const preferred = preferredModel?.keyId === keyId ? preferredModel.modelId : ''
      preferredModel = null
      modelId.value = preferred && list.includes(preferred) ? preferred : (list[0] ?? '')
    }
  }
  catch (cause) {
    if (seq === modelSequence)
      error.value = cause instanceof Error ? cause.message : '读取模型列表失败'
  }
  finally {
    if (seq === modelSequence) {
      modelsLoading.value = false
      restoringInitialModel = false
      if (settingsDirty)
        startSettingsSave()
    }
  }
})

async function runAccount(accountId: string, settings: {
  clientKeyId: string
  modelId: string
  operatingPoint: OperatingPoint
  rounds: number
  reasoningEffort: string
}) {
  if (stopRequested.value) {
    setRow(accountId, { phase: 'stopped' })
    return
  }
  setRow(accountId, { phase: 'running', done: 0, total: settings.rounds })
  try {
    let run = await startRun({
      accountId,
      clientKeyId: settings.clientKeyId,
      modelId: settings.modelId,
      operatingPoint: settings.operatingPoint,
      rounds: settings.rounds,
      reasoningEffort: settings.reasoningEffort,
    })
    upsertRun(run)
    setRow(accountId, {
      phase: 'running',
      runId: run.id,
      done: run.validSequences.length,
      total: run.targetValid,
    })
    while (run.status === 'running' && !stopRequested.value) {
      run = await stepRun(run.id)
      upsertRun(run)
      setRow(accountId, {
        phase: 'running',
        runId: run.id,
        done: run.validSequences.length,
        total: run.targetValid,
      })
    }
    if (stopRequested.value && (run.status === 'running' || run.status === 'paused' || run.status === 'ready')) {
      run = await stopRun(run.id)
      upsertRun(run)
    }
    if (run.status === 'completed') {
      setRow(accountId, {
        phase: 'completed',
        runId: run.id,
        done: run.validSequences.length,
        total: run.targetValid,
      })
    }
    else if (run.status === 'stopped' || stopRequested.value) {
      setRow(accountId, { phase: 'stopped', runId: run.id })
    }
    else {
      setRow(accountId, {
        phase: 'failed',
        runId: run.id,
        error: run.lastError || '测试未完成',
      })
    }
  }
  catch (cause) {
    const message = cause instanceof Error ? cause.message : '测试失败'
    setRow(accountId, { phase: stopRequested.value ? 'stopped' : 'failed', error: message })
  }
}

async function onStartBatch() {
  if (!canStart.value)
    return
  const queue = selectedIds.value.filter(id => enabledAccounts.value.some(account => account.accountId === id))
  if (queue.length === 0)
    return
  const settings = {
    clientKeyId: clientKeyId.value,
    modelId: modelId.value,
    operatingPoint: operatingPoint.value,
    rounds: rounds.value,
    reasoningEffort: reasoningEffort.value,
  }
  const limit = Math.min(10, Math.max(1, concurrency.value))
  stopRequested.value = false
  batchRunning.value = true
  error.value = ''
  const nextStates: Record<string, RowState> = {}
  for (const id of queue)
    nextStates[id] = { phase: 'queued' }
  rowStates.value = nextStates

  let cursor = 0
  const worker = async () => {
    while (cursor < queue.length) {
      const index = cursor
      cursor += 1
      const accountId = queue[index]
      if (stopRequested.value) {
        setRow(accountId, { phase: 'stopped' })
        continue
      }
      await runAccount(accountId, settings)
    }
  }
  try {
    await Promise.all(Array.from({ length: Math.min(limit, queue.length) }, () => worker()))
  }
  finally {
    const stopped = stopRequested.value
    batchRunning.value = false
    stopRequested.value = false
    // 批量测试正常跑完后自动取消之前的选中；中途停止则保留选中，方便重新测试。
    if (!stopped)
      selectedIds.value = []
  }
}

async function onTestAccount(accountId: string) {
  const account = accounts.value.find(item => item.accountId === accountId)
  if (!account || !canTestAccount(account))
    return
  const settings = {
    clientKeyId: clientKeyId.value,
    modelId: modelId.value,
    operatingPoint: operatingPoint.value,
    rounds: rounds.value,
    reasoningEffort: reasoningEffort.value,
  }
  singleRunningIds.value = [...singleRunningIds.value, accountId]
  error.value = ''
  try {
    await runAccount(accountId, settings)
  }
  finally {
    singleRunningIds.value = singleRunningIds.value.filter(id => id !== accountId)
    nowMs.value = Date.now()
  }
}

function onStopBatch() {
  if (!batchRunning.value)
    return
  stopRequested.value = true
  const next = { ...rowStates.value }
  for (const [id, state] of Object.entries(next)) {
    if (state.phase === 'queued')
      next[id] = { phase: 'stopped' }
  }
  rowStates.value = next
}

async function onCheckUpdate() {
  checkingUpdate.value = true
  updateError.value = ''
  bankNotice.value = ''
  try {
    updateCheck.value = await checkBankUpdate()
  }
  catch (cause) {
    updateError.value = cause instanceof Error ? cause.message : '检查更新失败'
  }
  finally {
    checkingUpdate.value = false
  }
}

async function onUpdateBank() {
  updatingBank.value = true
  updateError.value = ''
  bankNotice.value = ''
  try {
    const updated = await updateBank(updateCheck.value?.latestCommit)
    if (snapshot.value)
      snapshot.value = { ...snapshot.value, bank: updated }
    updateCheck.value = null
    bankNotice.value = `已更新至 ${shortCommit(updated.sourceCommit)}`
  }
  catch (cause) {
    updateError.value = cause instanceof Error ? cause.message : '更新指纹库失败'
  }
  finally {
    updatingBank.value = false
  }
}

async function onRollbackBank() {
  rollingBackBank.value = true
  updateError.value = ''
  bankNotice.value = ''
  try {
    const restored = await rollbackBank()
    if (snapshot.value)
      snapshot.value = { ...snapshot.value, bank: restored }
    updateCheck.value = null
    bankNotice.value = `已回滚到 ${shortCommit(restored.sourceCommit)}`
  }
  catch (cause) {
    updateError.value = cause instanceof Error ? cause.message : '回滚指纹库失败'
  }
  finally {
    rollingBackBank.value = false
  }
}

function shortCommit(commit: string): string {
  return commit.slice(0, 7)
}

function formatTime(ms: number): string {
  return new Date(ms).toLocaleString('zh-CN', { hour12: false })
}

onMounted(() => {
  void loadSnapshot()
  clockTimer = setInterval(() => {
    nowMs.value = Date.now()
  }, 30_000)
})

onBeforeUnmount(() => {
  stopRequested.value = true
  if (clockTimer !== undefined)
    clearInterval(clockTimer)
})
</script>

<template>
  <ZConfigProvider :locale="zhHans">
    <main class="flex min-w-0 flex-col gap-3 font-sans text-z-text">
      <ZTabs v-model="activeTab" aria-label="账号模型体检">
        <ZTabPane name="test" label="测试" />
        <ZTabPane name="settings" label="设置" />
      </ZTabs>

      <div v-if="error" class="error-panel" role="alert">
        <strong>操作未完成</strong>
        <p>{{ error }}</p>
      </div>

      <div v-if="snapshot?.groupsError" class="error-panel" role="alert">
        <strong>分组信息读取不完整</strong>
        <p>{{ snapshot.groupsError }}</p>
      </div>

      <div v-if="groupsNotice" class="error-panel" role="status">
        <p>{{ groupsNotice }}</p>
      </div>

      <div v-if="settingsLoadError" class="error-panel" role="alert">
        <strong>无法恢复已保存的设置，自动保存已暂停</strong>
        <p>{{ settingsLoadError }}</p>
        <div>
          <ZButton size="small" :loading="loading" @click="loadSnapshot">
            重新加载
          </ZButton>
        </div>
      </div>

      <div v-if="settingsSaveError" class="error-panel" role="alert">
        <strong>设置保存失败</strong>
        <p>{{ settingsSaveError }}</p>
        <div>
          <ZButton size="small" @click="scheduleSettingsSave">
            重试保存
          </ZButton>
        </div>
      </div>

      <div v-show="activeTab === 'settings'" class="tab-content">
      <section class="settings-bar">
        <label class="setting">
          <span>计量 Key</span>
          <ZSelect v-model="clientKeyId" :options="keyOptions" :disabled="batchRunning || loading" placeholder="选择 Key" />
        </label>
        <label class="setting">
          <span>请求模型</span>
          <ZSelect v-model="modelId" :options="modelOptions" :disabled="batchRunning || modelsLoading || !clientKeyId" placeholder="选择模型" />
        </label>
        <label class="setting setting-narrow">
          <span>思考档位</span>
          <ZSelect v-model="reasoningEffort" :options="reasoningEffortOptions" :disabled="batchRunning" />
        </label>
        <label class="setting setting-narrow">
          <span>测试轮数</span>
          <ZSelect v-model="rounds" :options="roundOptions" :disabled="batchRunning" />
        </label>
        <label class="setting setting-narrow">
          <span>并发数量</span>
          <ZSelect v-model="concurrency" :options="concurrencyOptions" :disabled="batchRunning" />
        </label>
        <label class="setting setting-narrow">
          <span>归因档位</span>
          <ZSelect v-model="operatingPoint" :options="operatingPointOptions" :disabled="batchRunning" />
        </label>
      </section>
      <p v-if="settingsSaveStatus" class="m-0 text-z-xs muted" role="status">{{ settingsSaveStatus }}</p>

      <section class="bank-panel cooling-panel">
        <label class="setting cooling-setting">
          <span>降智冷却分组</span>
          <ZSelect
            v-model="coolingSelection"
            :options="coolingOptions"
            :disabled="loading || coolingSaving || movingAccountIds.length > 0 || !snapshot"
            placeholder="选择降智冷却分组"
            aria-label="降智冷却分组"
          />
        </label>
        <p class="m-0 text-z-xs muted">
          点击“降智冷却”会先保存账号原有分组，再将账号移入所选分组；点击“恢复”会恢复原分组。
          <template v-if="coolingSaving">正在保存…</template>
          <template v-else-if="coolingSaved">已自动保存</template>
        </p>
      </section>

      <section class="bank-panel">
        <div class="bank-panel-head">
          <strong>指纹库</strong>
          <span class="muted text-z-xs">
            {{ bank?.activeSource === 'override' ? '热更新' : '内置' }}
            · {{ bank ? shortCommit(bank.sourceCommit) : '—' }}
            · {{ bank?.modelCount ?? 0 }} 模型
          </span>
        </div>
        <div class="flex flex-wrap gap-2">
          <ZButton size="small" :loading="checkingUpdate" :disabled="updatingBank || rollingBackBank" @click="onCheckUpdate">
            检查更新
          </ZButton>
          <ZButton
            v-if="updateCheck?.updateAvailable"
            size="small"
            type="primary"
            :loading="updatingBank"
            @click="onUpdateBank"
          >
            更新
          </ZButton>
          <ZButton
            v-if="bank?.activeSource === 'override'"
            size="small"
            :loading="rollingBackBank"
            @click="onRollbackBank"
          >
            回滚
          </ZButton>
        </div>
        <p v-if="bankNotice" class="m-0 text-z-xs">{{ bankNotice }}</p>
        <p v-if="updateError" class="m-0 text-z-xs">{{ updateError }}</p>
        <p v-else-if="updateCheck && !updateCheck.updateAvailable" class="m-0 text-z-xs muted">已是最新</p>
        <p v-else-if="updateCheck?.updateAvailable" class="m-0 text-z-xs muted">
          可更新到 {{ shortCommit(updateCheck.latestCommit) }}
        </p>
      </section>
      </div>

      <div v-show="activeTab === 'test'" class="tab-content">
      <section class="toolbar">
        <span v-if="progressText" class="muted text-z-sm">进度 {{ progressText }}</span>
        <div class="toolbar-actions">
          <ZButton :disabled="loading" @click="loadSnapshot">
            刷新
          </ZButton>
          <ZButton v-if="selectedCount > 0" :disabled="batchRunning" @click="clearSelection">
            清空已选
          </ZButton>
          <ZButton v-if="batchRunning" :disabled="stopRequested" @click="onStopBatch">
            停止测试
          </ZButton>
          <ZButton type="primary" :disabled="!canStart" :loading="batchRunning" @click="onStartBatch">
            开始测试{{ selectedCount ? ` (${selectedCount})` : '' }}
          </ZButton>
        </div>
      </section>

      <section class="filter-bar" aria-label="账号筛选">
        <label class="filter-field filter-account">
          <span>账号</span>
          <ZInput v-model="accountFilter" size="small" clearable placeholder="名称、邮箱或账号 ID" />
        </label>
        <div class="filter-field">
          <span>套餐</span>
          <ZSelect v-model="planFilter" size="small" :options="planFilterOptions" aria-label="筛选套餐" />
        </div>
        <div class="filter-field">
          <span>分组</span>
          <ZSelect v-model="groupFilter" size="small" :options="groupFilterOptions" aria-label="筛选分组" />
        </div>
        <div class="filter-field">
          <span>测试结果</span>
          <ZSelect v-model="resultFilter" size="small" :options="resultFilterOptions" aria-label="筛选测试结果" />
        </div>
        <ZButton v-if="hasFilters" size="small" @click="resetFilters">
          重置筛选
        </ZButton>
      </section>

      <div class="overflow-x-auto table-wrap">
        <table class="data-table">
          <thead>
            <tr>
              <th class="check-col">
                <input
                  ref="selectAllBox"
                  type="checkbox"
                  :checked="allPageSelected"
                  :disabled="batchRunning || pageEnabledAccounts.length === 0"
                  aria-label="全选当前页账号"
                  @change="toggleAll(($event.target as HTMLInputElement).checked)"
                >
              </th>
              <th v-for="column in sortableColumns" :key="column.key" :aria-sort="ariaSort(column.key)">
                <button
                  type="button"
                  class="sort-button"
                  :class="{ active: sortKey === column.key }"
                  :title="sortKey === column.key && sortDirection === 'asc' ? '点击降序排列' : '点击升序排列'"
                  @click="toggleSort(column.key)"
                >
                  {{ column.label }}
                  <span v-if="sortKey === column.key" class="sort-indicator" aria-hidden="true">
                    {{ sortDirection === 'asc' ? '↑' : '↓' }}
                  </span>
                </button>
              </th>
              <th class="actions-col">操作</th>
            </tr>
          </thead>
          <tbody v-if="accounts.length">
            <tr v-for="account in pageAccounts" :key="account.accountId">
              <td class="check-col">
                <input
                  type="checkbox"
                  :checked="selectedIds.includes(account.accountId)"
                  :disabled="batchRunning || !account.enabled"
                  :aria-label="`选择 ${accountLabel(account)}`"
                  @change="toggleAccount(account.accountId, ($event.target as HTMLInputElement).checked)"
                >
              </td>
              <td>
                <div class="account-cell">
                  <strong>{{ accountLabel(account) }}</strong>
                  <span class="muted text-z-xs">{{ account.accountId }}</span>
                  <ZTag v-if="!account.enabled" size="small" type="warning">已停用</ZTag>
                </div>
              </td>
              <td>{{ planLabel(account) }}</td>
              <td class="group-cell">
                <div v-if="accountGroups(account).length" class="group-list">
                  <span
                    v-for="id in accountGroups(account)"
                    :key="id"
                    class="group-pill"
                    :class="{ 'group-pill-cooling': id === coolingGroupId }"
                    :title="groupName(account, id)"
                  >{{ groupName(account, id) }}</span>
                </div>
                <span v-else>—</span>
              </td>
              <td>
                <ZTag size="small" :type="statusType(account.accountId)">
                  {{ statusText(account.accountId) }}
                </ZTag>
              </td>
              <td>
                <div class="result-cell">
                  <ZTag
                    v-if="resultText(account.accountId) !== '—'"
                    size="small"
                    :type="resultText(account.accountId) === '未降智' ? 'success' : 'danger'"
                  >
                    {{ resultText(account.accountId) }}
                  </ZTag>
                  <span v-else>—</span>
                </div>
              </td>
              <td class="time-col" :title="lastTestExact(account.accountId)">
                {{ lastTestRelative(account.accountId) }}
              </td>
              <td class="actions-col">
                <div class="row-actions">
                  <ZButton
                    size="small"
                    :disabled="!canTestAccount(account)"
                    :loading="singleRunningIds.includes(account.accountId)"
                    @click="onTestAccount(account.accountId)"
                  >
                    测试
                  </ZButton>
                  <span class="cooling-action" :title="coolingTitle(account)">
                    <ZButton
                      size="small"
                      :disabled="coolingDisabled(account)"
                      :loading="movingAccountIds.includes(account.accountId)"
                      @click="onCoolingAction(account.accountId)"
                    >
                      {{ showsRestore(account) ? '恢复' : '降智冷却' }}
                    </ZButton>
                  </span>
                  <ZButton size="small" :disabled="!hasDetail(account.accountId)" @click="detailAccountId = account.accountId">
                    报告
                  </ZButton>
                </div>
              </td>
            </tr>
          </tbody>
        </table>
        <ZEmpty v-if="!loading && accounts.length === 0" description="没有可显示的账号" />
        <ZEmpty v-else-if="!loading && filteredAccounts.length === 0" description="没有符合筛选条件的账号" />
      </div>

      <div class="pagination-bar">
        <span class="muted text-z-sm">
          <template v-if="hasFilters">筛选出 {{ filteredAccounts.length }} / {{ accounts.length }} 个账号</template>
          <template v-else>共 {{ accounts.length }} 个账号</template>
        </span>
        <span class="muted text-z-sm">已选 {{ selectedCount }} 个</span>
        <span class="muted text-z-sm">第 {{ currentPage }} / {{ pageCount }} 页</span>
        <ZPagination
          :total="filteredAccounts.length"
          :current-page="currentPage"
          :page-size="pageSize"
          :page-sizes="[20, 50, 100]"
          :disabled="loading"
          @update:current-page="onPageChange"
          @update:page-size="onPageSizeChange"
        />
      </div>

      </div>

      <div v-if="detailAccountId" class="detail-overlay" @click.self="detailAccountId = null">
        <div class="detail-dialog" role="dialog" aria-modal="true" aria-label="测试详情">
          <div class="detail-head">
            <strong>测试详情</strong>
            <ZButton size="small" @click="detailAccountId = null">关闭</ZButton>
          </div>
          <p v-if="rowStates[detailAccountId]?.error" class="sample-error" role="status">
            测试失败：{{ rowStates[detailAccountId]?.error }}
          </p>
          <RunReport
            v-if="detailRun"
            :run="detailRun"
            :stepping="false"
            :control-busy="true"
            @refresh="refreshRuns"
          />
          <ZEmpty v-else-if="!rowStates[detailAccountId]?.error" description="还没有详细报告" />
        </div>
      </div>
    </main>
  </ZConfigProvider>
</template>
