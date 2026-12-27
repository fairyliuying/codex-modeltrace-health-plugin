<script setup lang="ts">
import type { BankUpdateCheck, OperatingPoint, RunRecord, RunStatus, Snapshot } from './api'
import { ZAlert, ZButton, ZCard, ZConfigProvider, ZEmpty, ZSelect, ZTag } from '@codex-proxy/ui'
import { zhHans } from '@codex-proxy/ui/locale'
import { computed, onBeforeUnmount, onMounted, shallowRef, watch } from 'vue'
import {
  checkBankUpdate,
  deleteRun,
  fetchModels,
  fetchSnapshot,
  pauseRun,
  resumeRun,
  rollbackBank,
  startRun,
  stepRun,
  stopRun,
  updateBank,
} from './api'
import RunReport from './components/RunReport.vue'

const snapshot = shallowRef<Snapshot | null>(null)
const loading = shallowRef(true)
const error = shallowRef('')

const accountId = shallowRef('')
const clientKeyId = shallowRef('')
const modelId = shallowRef('')
const operatingPoint = shallowRef<OperatingPoint>('default')
const models = shallowRef<string[]>([])
const modelsLoading = shallowRef(false)

// 检测执行与历史状态
const runs = shallowRef<RunRecord[]>([])
const selectedRunId = shallowRef<string | null>(null)
const stepping = shallowRef(false)
const controlBusy = shallowRef(false)
let stopLoopRequested = false

// 指纹库检查 / 热更新 / 回滚状态
const checkingUpdate = shallowRef(false)
const updatingBank = shallowRef(false)
const rollingBackBank = shallowRef(false)
const updateCheck = shallowRef<BankUpdateCheck | null>(null)
const bankNotice = shallowRef('')
const updateError = shallowRef('')

const operatingPointOptions = [
  { label: '默认平衡档（推荐）', value: 'default', description: 'τ≥46% · 1.65×次选 · 1.40×未知' },
  { label: '宽松档', value: 'relaxed', description: 'τ≥40% · 1.80×次选 · 1.20×未知' },
  { label: '严格档', value: 'strict', description: 'τ≥60% · 3.50×次选 · 2.00×未知' },
]

const accountOptions = computed(() =>
  (snapshot.value?.accounts ?? []).map(account => ({
    label: account.email?.trim() || account.name,
    value: account.accountId,
    disabled: !account.enabled,
    description: account.enabled ? (account.planType ?? undefined) : '已停用',
  })),
)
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

const selectedRun = computed(() =>
  runs.value.find(r => r.id === selectedRunId.value) ?? null,
)
const activeRunningRun = computed(() =>
  runs.value.find(r => r.status === 'running') ?? null,
)
const canStart = computed(() =>
  !loading.value
  && !stepping.value
  && !controlBusy.value
  && Boolean(accountId.value && clientKeyId.value && modelId.value),
)

function upsertRun(updated: RunRecord) {
  const next = runs.value.filter(r => r.id !== updated.id && r.slot !== updated.slot)
  next.unshift(updated)
  next.sort((a, b) => b.createdAtMs - a.createdAtMs)
  runs.value = next
}

async function loadSnapshot() {
  loading.value = true
  error.value = ''
  try {
    const data = await fetchSnapshot()
    snapshot.value = data
    runs.value = data.runs ?? []
    if (!selectedRunId.value && runs.value.length > 0) {
      selectedRunId.value = runs.value[0].id
    }
    accountId.value = data.accounts.find(account => account.enabled)?.accountId ?? ''
    clientKeyId.value = data.keys.find(key => key.enabled)?.id ?? ''
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : '读取插件数据失败'
  }
  finally {
    loading.value = false
  }
}

watch(clientKeyId, async (keyId) => {
  models.value = []
  modelId.value = ''
  if (!keyId)
    return
  modelsLoading.value = true
  try {
    models.value = await fetchModels(keyId)
    modelId.value = models.value[0] ?? ''
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : '读取模型列表失败'
  }
  finally {
    modelsLoading.value = false
  }
})

async function runStepLoop(runId: string) {
  if (stepping.value)
    return
  stepping.value = true
  stopLoopRequested = false
  error.value = ''
  try {
    while (!stopLoopRequested) {
      if (document.visibilityState === 'hidden') {
        try {
          const paused = await pauseRun(runId)
          upsertRun(paused)
        }
        catch {
          // 忽略隐藏页暂停错误
        }
        break
      }
      const updated = await stepRun(runId)
      upsertRun(updated)
      if (updated.status !== 'running')
        break
    }
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : '执行探测失败'
  }
  finally {
    stepping.value = false
  }
}

async function onStartRun() {
  if (!canStart.value)
    return
  controlBusy.value = true
  error.value = ''
  try {
    const created = await startRun({
      accountId: accountId.value,
      clientKeyId: clientKeyId.value,
      modelId: modelId.value,
      operatingPoint: operatingPoint.value,
    })
    upsertRun(created)
    selectedRunId.value = created.id
    controlBusy.value = false
    await runStepLoop(created.id)
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : '启动检测失败'
  }
  finally {
    controlBusy.value = false
  }
}

async function onPauseRun(runId: string) {
  stopLoopRequested = true
  controlBusy.value = true
  error.value = ''
  try {
    const updated = await pauseRun(runId)
    upsertRun(updated)
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : '暂停检测失败'
  }
  finally {
    controlBusy.value = false
  }
}

async function onResumeRun(runId: string) {
  if (stepping.value)
    return
  controlBusy.value = true
  error.value = ''
  try {
    const updated = await resumeRun(runId)
    upsertRun(updated)
    selectedRunId.value = updated.id
    controlBusy.value = false
    if (updated.status === 'running') {
      await runStepLoop(updated.id)
    }
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : '继续检测失败'
  }
  finally {
    controlBusy.value = false
  }
}

async function onStopRun(runId: string) {
  stopLoopRequested = true
  controlBusy.value = true
  error.value = ''
  try {
    const updated = await stopRun(runId)
    upsertRun(updated)
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : '停止检测失败'
  }
  finally {
    controlBusy.value = false
  }
}

async function onDeleteRun(runId: string) {
  controlBusy.value = true
  error.value = ''
  try {
    await deleteRun(runId)
    runs.value = runs.value.filter(r => r.id !== runId)
    if (selectedRunId.value === runId) {
      selectedRunId.value = runs.value[0]?.id ?? null
    }
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : '删除历史记录失败'
  }
  finally {
    controlBusy.value = false
  }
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
    if (snapshot.value) {
      snapshot.value = { ...snapshot.value, bank: updated }
    }
    updateCheck.value = null
    bankNotice.value = `已通过 v6_portable 兼容门禁并切换到指纹库 ${shortCommit(updated.sourceCommit)}（${updated.modelCount} 个候选模型）。`
  }
  catch (cause) {
    updateError.value = cause instanceof Error ? cause.message : '下载替换指纹库失败'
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
    if (snapshot.value) {
      snapshot.value = { ...snapshot.value, bank: restored }
    }
    updateCheck.value = null
    bankNotice.value = `已回滚到内置指纹库 ${shortCommit(restored.sourceCommit)}。`
  }
  catch (cause) {
    updateError.value = cause instanceof Error ? cause.message : '回滚内置指纹库失败'
  }
  finally {
    rollingBackBank.value = false
  }
}

function handleVisibilityChange() {
  if (document.visibilityState === 'hidden' && stepping.value) {
    stopLoopRequested = true
  }
}

function shortCommit(commit: string): string {
  return commit.slice(0, 7)
}

function formatTime(ms: number): string {
  return new Date(ms).toLocaleString('zh-CN', { hour12: false })
}

function statusLabel(status: RunStatus): string {
  switch (status) {
    case 'running': return '检测中'
    case 'paused': return '已暂停'
    case 'completed': return '已完成'
    case 'stopped': return '已停止'
    default: return '就绪'
  }
}

function statusTagType(status: RunStatus): 'primary' | 'warning' | 'success' | 'info' | 'default' {
  switch (status) {
    case 'running': return 'primary'
    case 'paused': return 'warning'
    case 'completed': return 'success'
    case 'stopped': return 'info'
    default: return 'default'
  }
}

function runVerdictSummary(run: RunRecord): string {
  const a = run.analysis
  if (!a)
    return run.lastError ? `失败：${run.lastError}` : '尚无有效样本'
  const pct = `${(a.probability * 100).toFixed(1)}%`
  return a.decision === 'accept'
    ? `更接近 ${a.acceptedModelName}（${pct}）`
    : `暂不归因 · 首选 ${a.predictionName}（${pct}）`
}

onMounted(() => {
  document.addEventListener('visibilitychange', handleVisibilityChange)
  loadSnapshot()
})

onBeforeUnmount(() => {
  stopLoopRequested = true
  document.removeEventListener('visibilitychange', handleVisibilityChange)
})
</script>

<template>
  <ZConfigProvider :locale="zhHans">
    <main
      class="flex min-w-0 flex-col gap-4 font-sans text-z-text"
      style="min-height: inherit"
    >
      <ZAlert
        v-if="error"
        type="error"
        :title="error"
        closable
        show-icon
        @close="error = ''"
      />

      <!-- 检测设置与执行控制 -->
      <ZCard header="检测设置">
        <div class="grid gap-3 md:grid-cols-2 lg:grid-cols-4">
          <label class="grid gap-1.5">
            <span class="text-z-xs text-z-text-secondary">账号</span>
            <ZSelect
              v-model="accountId"
              :options="accountOptions"
              :disabled="loading || stepping || !accountOptions.length"
              placeholder="暂无可用账号"
              empty-text="暂无可用账号"
              aria-label="账号"
            />
          </label>
          <label class="grid gap-1.5">
            <span class="text-z-xs text-z-text-secondary">Key</span>
            <ZSelect
              v-model="clientKeyId"
              :options="keyOptions"
              :disabled="loading || stepping || !keyOptions.length"
              placeholder="暂无可用 Key"
              empty-text="暂无可用 Key"
              aria-label="Key"
            />
          </label>
          <label class="grid gap-1.5">
            <span class="text-z-xs text-z-text-secondary">请求模型</span>
            <ZSelect
              v-model="modelId"
              :options="modelOptions"
              :disabled="modelsLoading || stepping || !modelOptions.length"
              :placeholder="modelsLoading ? '正在读取模型' : '暂无可用模型'"
              empty-text="暂无可用模型"
              aria-label="请求模型"
            />
          </label>
          <label class="grid gap-1.5">
            <span class="text-z-xs text-z-text-secondary">归因档位</span>
            <ZSelect
              v-model="operatingPoint"
              :options="operatingPointOptions"
              :disabled="stepping"
              aria-label="归因档位"
            />
          </label>
        </div>

        <div class="mt-4 flex flex-wrap items-center gap-3">
          <ZButton
            type="primary"
            :disabled="!canStart"
            @click="onStartRun"
          >
            {{ stepping ? '检测进行中…' : '开始检测' }}
          </ZButton>

          <template v-if="activeRunningRun || (selectedRun && selectedRun.status === 'running')">
            <ZButton
              type="warning"
              :disabled="controlBusy"
              @click="onPauseRun((activeRunningRun ?? selectedRun)!.id)"
            >
              暂停
            </ZButton>
            <ZButton
              type="danger"
              plain
              :disabled="controlBusy"
              @click="onStopRun((activeRunningRun ?? selectedRun)!.id)"
            >
              停止
            </ZButton>
          </template>

          <template v-else-if="selectedRun && selectedRun.status === 'paused'">
            <ZButton
              type="primary"
              plain
              :disabled="stepping || controlBusy"
              @click="onResumeRun(selectedRun.id)"
            >
              继续检测
            </ZButton>
            <ZButton
              type="danger"
              plain
              :disabled="controlBusy"
              @click="onStopRun(selectedRun.id)"
            >
              停止
            </ZButton>
          </template>

          <span class="text-z-xs text-z-text-tertiary">
            固定 3 轮 ModelTrace 数字选择（附 2 次重试预算），每轮有效样本产生后实时更新归因，切离页面时自动暂停发题。
          </span>
        </div>
      </ZCard>

      <!-- 实时归因 / 选中报告 -->
      <RunReport
        v-if="selectedRun"
        :run="selectedRun"
        :stepping="stepping && selectedRun.status === 'running'"
      />

      <!-- 指纹库管理（热更新 + v6_portable 兼容门禁 + 回滚） -->
      <ZCard header="指纹库">
        <div v-if="bank" class="grid gap-3 text-z-sm">
          <div class="flex flex-wrap items-center gap-2">
            <ZTag :type="bank.activeSource === 'override' ? 'primary' : 'info'" size="small">
              {{ bank.activeSource === 'override' ? '热更新指纹库' : '内置指纹库' }}
            </ZTag>
            <span>
              {{ bank.methodName }} · {{ bank.modelCount }} 个候选模型 · 构建于 {{ bank.builtAt }}
            </span>
          </div>
          <p class="m-0 text-z-xs text-z-text-secondary">
            当前版本 {{ shortCommit(bank.sourceCommit) }}（{{ bank.schema }}），内置版本
            {{ shortCommit(bank.embeddedCommit) }}，来源 ModelTrace。
            更新与回滚均由用户手动触发，下载前强制执行 v6_portable 解码兼容门禁。
          </p>

          <ZAlert
            v-if="bankNotice"
            type="success"
            :title="bankNotice"
            closable
            show-icon
            @close="bankNotice = ''"
          />
          <ZAlert
            v-if="updateError"
            type="warning"
            :title="updateError"
            closable
            show-icon
            @close="updateError = ''"
          />

          <div class="flex flex-wrap items-center gap-3">
            <ZButton
              :disabled="checkingUpdate || updatingBank || rollingBackBank"
              @click="onCheckUpdate"
            >
              {{ checkingUpdate ? '正在检查…' : '检查更新' }}
            </ZButton>

            <ZButton
              v-if="updateCheck?.updateAvailable"
              type="primary"
              :disabled="updatingBank || rollingBackBank || stepping"
              @click="onUpdateBank"
            >
              {{ updatingBank ? '正在下载并校验…' : `下载并替换（${shortCommit(updateCheck.latestCommit)}）` }}
            </ZButton>

            <ZButton
              v-if="bank.activeSource === 'override'"
              type="warning"
              plain
              :disabled="rollingBackBank || updatingBank || stepping"
              @click="onRollbackBank"
            >
              {{ rollingBackBank ? '正在回滚…' : '回滚到内置指纹库' }}
            </ZButton>

            <span v-if="updateCheck && !updateCheck.updateAvailable" class="text-z-xs text-z-text-secondary">
              已是上游最新指纹库（{{ shortCommit(updateCheck.latestCommit) }}）。
            </span>
            <span v-else-if="updateCheck" class="text-z-xs text-z-text-secondary">
              上游新版本 {{ shortCommit(updateCheck.latestCommit) }}
              <template v-if="updateCheck.latestMessage">
                · {{ updateCheck.latestMessage }}
              </template>
            </span>
          </div>
        </div>
        <p v-else class="m-0 text-z-sm text-z-text-secondary">
          {{ loading ? '正在读取指纹库信息…' : '指纹库信息不可用' }}
        </p>
      </ZCard>

      <!-- 检测历史（最多 16 槽位） -->
      <ZCard>
        <template #header>
          <div class="flex items-center justify-between">
            <span class="font-medium">检测历史（{{ runs.length }} / 16）</span>
          </div>
        </template>
        <div v-if="runs.length" class="grid gap-2">
          <div
            v-for="item in runs"
            :key="item.id"
            class="flex flex-wrap items-center justify-between gap-3 rounded-z border px-3 py-2.5 text-z-xs"
            :class="item.id === selectedRunId ? 'border-z-primary' : 'border-z-border'"
          >
            <div class="grid gap-1">
              <div class="flex flex-wrap items-center gap-2">
                <ZTag :type="statusTagType(item.status)" size="small">
                  {{ statusLabel(item.status) }}
                </ZTag>
                <span class="font-medium">{{ item.accountLabel }}</span>
                <span class="text-z-text-secondary">{{ item.modelId }}</span>
                <span class="text-z-text-tertiary">
                  有效 {{ item.validSequences.length }}/{{ item.targetValid }} ·
                  {{ formatTime(item.createdAtMs) }}
                </span>
              </div>
              <div class="text-z-text-secondary">
                {{ runVerdictSummary(item) }}
              </div>
            </div>
            <div class="flex flex-wrap items-center gap-2">
              <ZButton
                size="small"
                :type="item.id === selectedRunId ? 'primary' : 'default'"
                plain
                @click="selectedRunId = item.id"
              >
                {{ item.id === selectedRunId ? '当前查看' : '查看报告' }}
              </ZButton>
              <ZButton
                v-if="item.status === 'paused'"
                size="small"
                type="primary"
                :disabled="stepping || controlBusy"
                @click="onResumeRun(item.id)"
              >
                继续
              </ZButton>
              <ZButton
                size="small"
                type="danger"
                text
                :disabled="(stepping && item.status === 'running') || controlBusy"
                @click="onDeleteRun(item.id)"
              >
                删除
              </ZButton>
            </div>
          </div>
        </div>
        <ZEmpty v-else description="暂无检测记录" />
      </ZCard>
    </main>
  </ZConfigProvider>
</template>
