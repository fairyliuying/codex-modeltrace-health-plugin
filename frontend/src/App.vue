<script setup lang="ts">
import type { BankUpdateCheck, OperatingPoint, RunRecord, Snapshot } from './api'
import { ZButton, ZConfigProvider, ZEmpty, ZPagination, ZSelect, ZTag } from '@codex-proxy/ui'
import { zhHans } from '@codex-proxy/ui/locale'
import { computed, onBeforeUnmount, onMounted, shallowRef, watch, watchEffect } from 'vue'
import {
  checkBankUpdate,
  fetchModels,
  fetchRuns,
  fetchSnapshot,
  rollbackBank,
  startRun,
  stepRun,
  stopRun,
  updateBank,
} from './api'
import RunReport from './components/RunReport.vue'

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
const bankOpen = shallowRef(false)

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
const pageCount = computed(() => Math.max(1, Math.ceil(accounts.value.length / pageSize.value)))
const pageAccounts = computed(() => {
  const start = (currentPage.value - 1) * pageSize.value
  return accounts.value.slice(start, start + pageSize.value)
})
const pageEnabledAccounts = computed(() => pageAccounts.value.filter(account => account.enabled))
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
  !loading.value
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

function resultText(accountId: string): string {
  const state = rowStates.value[accountId]
  if (state?.phase === 'failed')
    return state.error || '测试失败'
  const run = state?.runId
    ? runs.value.find(item => item.id === state.runId) ?? latestByAccount.value.get(accountId)
    : latestByAccount.value.get(accountId)
  if (!run)
    return '—'
  if (run.status === 'running' || run.status === 'ready' || state?.phase === 'running' || state?.phase === 'queued')
    return '—'
  if (run.lastError && run.status !== 'completed')
    return run.lastError
  const analysis = run.analysis
  if (!analysis)
    return run.status === 'stopped' ? '已停止' : '证据不足'
  const pct = `${(analysis.probability * 100).toFixed(1)}%`
  if (analysis.decision === 'accept')
    return `${analysis.acceptedModelName || analysis.predictionName} (${pct})`
  return `未确认 · Top1 ${analysis.predictionName}`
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
    && !loading.value
    && !modelsLoading.value
    && !batchRunning.value
    && Boolean(clientKeyId.value && modelId.value)
    && !isRowBusy(account.accountId)
}

function hasDetail(accountId: string): boolean {
  return Boolean(latestByAccount.value.get(accountId) || rowStates.value[accountId]?.runId)
}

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
    if (!clientKeyId.value || !data.keys.some(key => key.id === clientKeyId.value && key.enabled))
      clientKeyId.value = data.keys.find(key => key.enabled)?.id ?? ''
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
  if (!keyId)
    return
  modelsLoading.value = true
  try {
    const list = await fetchModels(keyId)
    if (seq === modelSequence) {
      models.value = list
      modelId.value = list[0] ?? ''
    }
  }
  catch (cause) {
    if (seq === modelSequence)
      error.value = cause instanceof Error ? cause.message : '读取模型列表失败'
  }
  finally {
    if (seq === modelSequence)
      modelsLoading.value = false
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
        <div class="setting bank-setting">
          <span>指纹库</span>
          <button type="button" class="bank-toggle" @click="bankOpen = !bankOpen">
            {{ bank ? shortCommit(bank.sourceCommit) : '—' }}
            · {{ bank?.modelCount ?? 0 }} 模型
          </button>
        </div>
      </section>

      <div v-if="bankOpen" class="bank-popover">
        <p class="m-0 text-z-xs muted">
          {{ bank?.activeSource === 'override' ? '热更新' : '内置' }}
          · {{ bank ? shortCommit(bank.sourceCommit) : '—' }}
        </p>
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
      </div>

      <div v-if="error" class="error-panel" role="alert">
        <strong>操作未完成</strong>
        <p>{{ error }}</p>
      </div>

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
              <th>账号</th>
              <th>测试状态</th>
              <th>测试结果</th>
              <th>上一次测试时间</th>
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
                  <ZTag v-else-if="account.planType" size="small">{{ account.planType }}</ZTag>
                </div>
              </td>
              <td>
                <ZTag size="small" :type="statusType(account.accountId)">
                  {{ statusText(account.accountId) }}
                </ZTag>
              </td>
              <td>
                <div class="result-cell">
                  <span>{{ resultText(account.accountId) }}</span>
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
                  <ZButton size="small" :disabled="!hasDetail(account.accountId)" @click="detailAccountId = account.accountId">
                    报告
                  </ZButton>
                </div>
              </td>
            </tr>
          </tbody>
        </table>
        <ZEmpty v-if="!loading && accounts.length === 0" description="没有可显示的账号" />
      </div>

      <div class="pagination-bar">
        <span class="muted text-z-sm">共 {{ accounts.length }} 个账号</span>
        <span class="muted text-z-sm">已选 {{ selectedCount }} 个</span>
        <span class="muted text-z-sm">第 {{ currentPage }} / {{ pageCount }} 页</span>
        <ZPagination
          :total="accounts.length"
          :current-page="currentPage"
          :page-size="pageSize"
          :page-sizes="[20, 50, 100]"
          :disabled="loading"
          @update:current-page="onPageChange"
          @update:page-size="onPageSizeChange"
        />
      </div>

      <div v-if="detailAccountId" class="detail-overlay" @click.self="detailAccountId = null">
        <div class="detail-dialog" role="dialog" aria-modal="true" aria-label="测试详情">
          <div class="detail-head">
            <strong>测试详情</strong>
            <ZButton size="small" @click="detailAccountId = null">关闭</ZButton>
          </div>
          <RunReport
            v-if="detailRun"
            :run="detailRun"
            :stepping="false"
            :control-busy="true"
            @refresh="refreshRuns"
          />
          <ZEmpty v-else description="还没有详细报告" />
        </div>
      </div>
    </main>
  </ZConfigProvider>
</template>
