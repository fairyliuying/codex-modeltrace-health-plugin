<script setup lang="ts">
import type { BankUpdateCheck, OperatingPoint, RunRecord, RunStatus, Snapshot } from './api'
import { ZButton, ZCard, ZConfigProvider, ZEmpty, ZIconButton, ZSegmented, ZSelect, ZTag } from '@codex-proxy/ui'
import { zhHans } from '@codex-proxy/ui/locale'
import { ArrowRight, Check, Fingerprint, FlaskConical, Play, RefreshCw, Trash2 } from '@lucide/vue'
import { computed, onBeforeUnmount, onMounted, shallowRef, watch } from 'vue'
import {
  checkBankUpdate,
  deleteRun,
  fetchModels,
  fetchRuns,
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
let modelSequence = 0

// 检测执行与历史状态
const runs = shallowRef<RunRecord[]>([])
const selectedRunId = shallowRef<string | null>(null)
const stepping = shallowRef(false)
const starting = shallowRef(false)
const controlBusy = shallowRef(false)
let keepRunning = false

// 指纹库检查 / 热更新 / 回滚状态
const checkingUpdate = shallowRef(false)
const updatingBank = shallowRef(false)
const rollingBackBank = shallowRef(false)
const updateCheck = shallowRef<BankUpdateCheck | null>(null)
const bankNotice = shallowRef('')
const updateError = shallowRef('')

const operatingPointOptions = [
  { label: '默认平衡', value: 'default' },
  { label: '宽松', value: 'relaxed' },
  { label: '严格', value: 'strict' },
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
const baselineOptions = computed(() => [
  {
    value: 'unified',
    label: `统一候选库 · ${bank.value?.modelCount ?? 0} 个模型`,
  },
])

const selectedRun = computed(() =>
  runs.value.find(r => r.id === selectedRunId.value) ?? null,
)
const canStart = computed(() =>
  !loading.value
  && !modelsLoading.value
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
    if (!accountId.value || !data.accounts.some(a => a.accountId === accountId.value && a.enabled)) {
      accountId.value = data.accounts.find(a => a.enabled)?.accountId ?? ''
    }
    if (!clientKeyId.value || !data.keys.some(k => k.id === clientKeyId.value && k.enabled)) {
      clientKeyId.value = data.keys.find(k => k.enabled)?.id ?? ''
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
    error.value = cause instanceof Error ? cause.message : '刷新检测历史失败'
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

async function pumpRun(runId: string) {
  if (stepping.value)
    return
  stepping.value = true
  keepRunning = true
  error.value = ''
  try {
    while (keepRunning) {
      if (document.visibilityState !== 'visible') {
        try {
          const paused = await pauseRun(runId)
          upsertRun(paused)
        }
        catch {
          // 页面不可见时静默停止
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
    error.value = `${cause instanceof Error ? cause.message : '执行探测失败'}；请刷新任务状态后再续测，避免重复请求`
  }
  finally {
    stepping.value = false
    keepRunning = false
  }
}

async function onStartRun() {
  if (!canStart.value)
    return
  starting.value = true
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
    starting.value = false
    controlBusy.value = false
    await pumpRun(created.id)
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : '启动检测失败'
  }
  finally {
    starting.value = false
    controlBusy.value = false
  }
}

async function onPauseRun(runId: string) {
  keepRunning = false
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
    if (updated.status === 'running')
      await pumpRun(updated.id)
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : '继续检测失败'
  }
  finally {
    controlBusy.value = false
  }
}

async function onStopRun(runId: string) {
  keepRunning = false
  controlBusy.value = true
  error.value = ''
  try {
    const updated = await stopRun(runId)
    upsertRun(updated)
  }
  catch (cause) {
    error.value = cause instanceof Error ? cause.message : '结束检测失败'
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
    bankNotice.value = `已通过 v6_portable 兼容门禁并切换至 ${shortCommit(updated.sourceCommit)}（${updated.modelCount} 个模型）`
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
    bankNotice.value = `已回滚到内置指纹库 ${shortCommit(restored.sourceCommit)}`
  }
  catch (cause) {
    updateError.value = cause instanceof Error ? cause.message : '回滚内置指纹库失败'
  }
  finally {
    rollingBackBank.value = false
  }
}

function handleVisibilityChange() {
  if (document.visibilityState !== 'visible')
    keepRunning = false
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
    case 'stopped': return '已结束'
    default: return '就绪'
  }
}

function historyVerdict(run: RunRecord): string {
  if (run.status !== 'completed' && run.status !== 'stopped')
    return statusLabel(run.status)
  const a = run.analysis
  if (!a)
    return '证据不足'
  const pct = `${(a.probability * 100).toFixed(1)}%`
  return a.decision === 'accept'
    ? `更接近 ${a.acceptedModelName} (${pct})`
    : `暂不归因 · ${a.predictionName}`
}

function historyTagType(run: RunRecord): 'primary' | 'warning' | 'success' | 'info' | 'default' {
  if (run.status === 'running')
    return 'primary'
  if (run.status === 'paused')
    return 'warning'
  if (run.status === 'completed')
    return run.analysis?.decision === 'accept' ? 'success' : 'warning'
  return 'info'
}

onMounted(() => {
  document.addEventListener('visibilitychange', handleVisibilityChange)
  void loadSnapshot()
})

onBeforeUnmount(() => {
  keepRunning = false
  document.removeEventListener('visibilitychange', handleVisibilityChange)
})
</script>

<template>
  <ZConfigProvider :locale="zhHans">
    <main class="flex min-w-0 flex-col gap-5 font-sans text-z-text">
      <!-- 顶部摘要行与刷新按钮 -->
      <div class="flex flex-wrap items-center justify-between gap-3">
        <p class="m-0 text-z-sm text-z-text-secondary">
          固定账号 · 原生代理链路 · ModelTrace 行为指纹
        </p>
        <ZIconButton
          aria-label="刷新账号和历史"
          :disabled="loading || stepping"
          @click="loadSnapshot"
        >
          <RefreshCw class="size-4" />
        </ZIconButton>
      </div>

      <!-- 错误面板 -->
      <div v-if="error" class="error-panel" role="alert">
        <strong>操作未完成</strong>
        <p>{{ error }}</p>
        <div>
          <ZButton size="small" @click="error = ''; loadSnapshot()">
            重新读取状态
          </ZButton>
        </div>
      </div>

      <!-- 双栏设置与说明区（对齐原插件布局） -->
      <div class="setup-grid">
        <ZCard>
          <template #header>
            <div class="flex items-center gap-3">
              <span class="section-icon">
                <FlaskConical class="size-5" />
              </span>
              <div>
                <h2>新建检测</h2>
                <p class="subtitle">使用已有账号，无需填写 API 地址或密钥</p>
              </div>
            </div>
          </template>

          <p v-if="loading" role="status" class="muted mt-0 text-z-sm">
            正在读取宿主账号与检测基线…
          </p>
          <p
            v-else-if="snapshot && (!snapshot.accounts.length || !snapshot.keys.length)"
            role="status"
            class="muted mt-0 text-z-sm"
          >
            请先在主项目启用 OpenAI 账号和测试 Key，然后刷新。
          </p>

          <div class="form-grid">
            <div class="field">
              <label id="account-label">检测账号</label>
              <ZSelect
                v-model="accountId"
                aria-labelledby="account-label"
                :options="accountOptions"
                :disabled="loading || stepping || !accountOptions.length"
                placeholder="选择已有账号"
                empty-text="暂无可用账号"
              />
            </div>

            <div class="field">
              <label id="key-label">计量 Key</label>
              <ZSelect
                v-model="clientKeyId"
                aria-labelledby="key-label"
                :options="keyOptions"
                :disabled="loading || stepping || !keyOptions.length"
                placeholder="选择用于计量的 Key"
                empty-text="暂无可用 Key"
              />
            </div>

            <div class="field">
              <label id="model-label">请求模型</label>
              <ZSelect
                v-model="modelId"
                aria-labelledby="model-label"
                :options="modelOptions"
                :disabled="!clientKeyId || modelsLoading || stepping || !modelOptions.length"
                :placeholder="modelsLoading ? '正在读取模型…' : '先选择计量 Key'"
                empty-text="暂无可用模型"
              />
            </div>

            <div class="field">
              <label id="claimed-label">对照基线</label>
              <ZSelect
                model-value="unified"
                aria-labelledby="claimed-label"
                :options="baselineOptions"
                disabled
              />
            </div>

            <div class="field col-span-full">
              <label id="op-label">判定档位</label>
              <ZSegmented
                v-model="operatingPoint"
                aria-label="判定档位"
                :options="operatingPointOptions"
                :disabled="stepping"
              />
            </div>

            <p class="col-span-full muted m-0 text-z-sm">
              三轮独立数字选择 · 同时比较 GPT / Claude 家族候选
            </p>
          </div>

          <div class="start-row">
            <p class="muted m-0 text-z-xs">
              3 个样本 · 最多 5 次请求（含重试）<br>
              真实调用会计入所选 Key 的用量；每次仅检测一个请求。
            </p>
            <ZButton
              type="primary"
              :disabled="!canStart"
              :loading="starting"
              @click="onStartRun"
            >
              <Play class="mr-1 size-4" />开始检测
            </ZButton>
          </div>
        </ZCard>

        <!-- 右侧说明与指纹库来源/热更新 -->
        <ZCard>
          <template #header>
            <div class="flex items-center gap-2">
              <Fingerprint class="size-5 text-z-text-secondary" />
              <h2>如何理解结果</h2>
            </div>
          </template>

          <div class="explanation">
            <p>
              这里比较的是<span class="font-semibold text-z-text">模型行为指纹</span>，不是智商分数，也不是模型身份认证
            </p>
            <ul>
              <li>
                <Check class="size-4" />
                <span>锁定所选账号，由主服务使用其原有代理和凭据发送</span>
              </li>
              <li>
                <Check class="size-4" />
                <span>错误、拒答和截断不算模型答错，失败后自动暂停</span>
              </li>
              <li>
                <Check class="size-4" />
                <span>切走页面后不再发下一题，重新打开可手动续测</span>
              </li>
            </ul>

            <div v-if="bank" class="baseline-meta">
              <span>检测引擎</span>
              <strong>ModelTrace v6（Rust）</strong>
              <span>指纹库来源</span>
              <strong>
                {{ bank.activeSource === 'override' ? '热更新' : '内置' }} ·
                {{ shortCommit(bank.sourceCommit) }}
              </strong>
              <span>候选模型</span>
              <strong>{{ bank.modelCount }} 个 · {{ bank.builtAt }}</strong>
            </div>

            <p class="mb-0 text-z-xs">
              概率在统一候选库内结合未知来源 U 竞争计算，未达显著优势阈值将自动拒判
            </p>
          </div>

          <!-- 指纹库更新与回滚 -->
          <div v-if="bank" class="source-box">
            <div class="flex items-center justify-between gap-2">
              <span class="font-semibold text-z-text">指纹库更新</span>
              <ZTag :type="bank.activeSource === 'override' ? 'primary' : 'info'" size="small">
                {{ bank.activeSource === 'override' ? '已热更新' : '内置版本' }}
              </ZTag>
            </div>
            <div class="flex flex-wrap items-center gap-2">
              <ZButton
                size="small"
                :disabled="checkingUpdate || updatingBank || rollingBackBank"
                @click="onCheckUpdate"
              >
                {{ checkingUpdate ? '检查中…' : '检查更新' }}
              </ZButton>
              <ZButton
                v-if="updateCheck?.updateAvailable"
                size="small"
                type="primary"
                :disabled="updatingBank || rollingBackBank || stepping"
                @click="onUpdateBank"
              >
                {{ updatingBank ? '下载校验中…' : `下载替换 (${shortCommit(updateCheck.latestCommit)})` }}
              </ZButton>
              <ZButton
                v-if="bank.activeSource === 'override'"
                size="small"
                type="warning"
                plain
                :disabled="rollingBackBank || updatingBank || stepping"
                @click="onRollbackBank"
              >
                {{ rollingBackBank ? '回滚中…' : '回滚内置' }}
              </ZButton>
            </div>
            <p v-if="bankNotice" class="m-0 text-z-xs text-z-success-text">
              {{ bankNotice }}
            </p>
            <p v-else-if="updateError" class="m-0 text-z-xs text-z-warning-on-container">
              {{ updateError }}
            </p>
            <p v-else-if="updateCheck && !updateCheck.updateAvailable" class="muted m-0 text-z-xs">
              已是上游最新（{{ shortCommit(updateCheck.latestCommit) }}）。
            </p>
            <p v-else-if="updateCheck" class="muted m-0 text-z-xs">
              发现上游提交 {{ shortCommit(updateCheck.latestCommit) }}
              <template v-if="updateCheck.latestMessage"> · {{ updateCheck.latestMessage }}</template>
            </p>
          </div>
        </ZCard>
      </div>

      <!-- 当前检测 / 报告卡片 -->
      <RunReport
        v-if="selectedRun"
        :run="selectedRun"
        :stepping="stepping && selectedRun.status === 'running'"
        :control-busy="controlBusy"
        @refresh="refreshRuns"
        @pause="onPauseRun"
        @resume="onResumeRun"
        @stop="onStopRun"
      />

      <!-- 检测历史卡片 -->
      <ZCard>
        <template #header>
          <div class="flex flex-wrap items-center justify-between gap-3">
            <div>
              <h2>检测历史</h2>
              <p class="subtitle">保留最近 16 条记录 · 报告沿用检测时的基线，不重新评分</p>
            </div>
            <ZTag size="small">{{ runs.length }} 条</ZTag>
          </div>
        </template>

        <div v-if="runs.length" class="overflow-x-auto">
          <table class="data-table">
            <thead>
              <tr>
                <th>检测时间</th>
                <th>账号</th>
                <th>请求模型</th>
                <th>有效样本</th>
                <th>检测结果</th>
                <th>操作</th>
              </tr>
            </thead>
            <tbody>
              <tr v-for="row in runs" :key="row.id">
                <td class="whitespace-nowrap text-z-xs">{{ formatTime(row.createdAtMs) }}</td>
                <td class="font-medium">{{ row.accountLabel }}</td>
                <td class="font-mono text-z-xs">{{ row.modelId }}</td>
                <td class="font-mono text-z-xs">{{ row.validSequences.length }} / {{ row.targetValid }}</td>
                <td>
                  <ZTag :type="historyTagType(row)" size="small">
                    {{ historyVerdict(row) }}
                  </ZTag>
                </td>
                <td>
                  <div class="flex items-center gap-1">
                    <ZIconButton
                      size="small"
                      :aria-label="`查看 ${row.accountLabel} 的检测报告`"
                      :type="row.id === selectedRunId ? 'primary' : 'default'"
                      :disabled="stepping || controlBusy"
                      @click="selectedRunId = row.id"
                    >
                      <ArrowRight class="size-4" />
                    </ZIconButton>
                    <ZIconButton
                      v-if="row.status === 'paused'"
                      size="small"
                      type="primary"
                      aria-label="继续检测"
                      :disabled="stepping || controlBusy"
                      @click="onResumeRun(row.id)"
                    >
                      <Play class="size-3.5" />
                    </ZIconButton>
                    <ZIconButton
                      size="small"
                      type="danger"
                      aria-label="删除历史记录"
                      :disabled="(stepping && row.status === 'running') || controlBusy"
                      @click="onDeleteRun(row.id)"
                    >
                      <Trash2 class="size-3.5" />
                    </ZIconButton>
                  </div>
                </td>
              </tr>
            </tbody>
          </table>
        </div>
        <ZEmpty v-else description="还没有检测记录。选择账号，开始第一次检测。" />
      </ZCard>
    </main>
  </ZConfigProvider>
</template>
