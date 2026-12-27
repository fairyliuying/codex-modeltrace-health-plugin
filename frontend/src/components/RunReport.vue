<script setup lang="ts">
import type { AttemptOutcome, RunRecord, RunStatus } from '../api'
import { ZButton, ZCard, ZIconButton, ZSegmented, ZTag } from '@codex-proxy/ui'
import { Copy, Pause, Play, RefreshCw, ShieldCheck, Square } from '@lucide/vue'
import { computed, shallowRef } from 'vue'

const props = defineProps<{
  run: RunRecord
  stepping: boolean
  controlBusy: boolean
}>()

const emit = defineEmits<{
  refresh: []
  pause: [runId: string]
  resume: [runId: string]
  stop: [runId: string]
}>()

const reportView = shallowRef('fingerprint')
const showAllCandidates = shallowRef(false)
const copied = shallowRef(false)

const validCount = computed(() => props.run.validSequences.length)
const failures = computed(() =>
  props.run.attempts.filter(a => a.outcome !== 'accepted').length,
)
const finished = computed(() =>
  props.run.status === 'completed' || props.run.status === 'stopped',
)
const analysis = computed(() => props.run.analysis ?? null)
const visibleCandidates = computed(() => {
  const list = analysis.value?.results ?? []
  return showAllCandidates.value ? list : list.slice(0, 5)
})

const verdictText = computed(() => {
  const a = analysis.value
  if (!a) {
    if (props.run.status === 'running')
      return '采集中…'
    if (props.run.status === 'paused')
      return '已暂停'
    return '证据不足'
  }
  if (a.decision === 'accept') {
    return `更接近 ${a.acceptedModelName}`
  }
  return validCount.value < props.run.targetValid ? '样本不足 · 暂不归因' : '暂不归因'
})

function formatPct(value: number): string {
  return `${(value * 100).toFixed(1)}%`
}

function formatRatio(value: number): string {
  if (!Number.isFinite(value))
    return '∞'
  return `${value.toFixed(2)}×`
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

function statusTagType(status: RunStatus): 'primary' | 'warning' | 'success' | 'info' | 'default' {
  switch (status) {
    case 'running': return 'primary'
    case 'paused': return 'warning'
    case 'completed': return analysis.value?.decision === 'accept' ? 'success' : 'warning'
    case 'stopped': return 'info'
    default: return 'default'
  }
}

function outcomeLabel(outcome: AttemptOutcome): string {
  switch (outcome) {
    case 'accepted': return '有效'
    case 'insufficient': return '数字不足'
    case 'error': return '异常'
  }
}

function outcomeTagType(outcome: AttemptOutcome): 'success' | 'warning' | 'danger' {
  switch (outcome) {
    case 'accepted': return 'success'
    case 'insufficient': return 'warning'
    case 'error': return 'danger'
  }
}

function operatingPointLabel(op: string): string {
  switch (op) {
    case 'relaxed': return '宽松档'
    case 'strict': return '严格档'
    default: return '默认平衡档'
  }
}

function formatTime(ms: number): string {
  return new Date(ms).toLocaleString('zh-CN', { hour12: false })
}

async function copyDiagnosticSummary() {
  const r = props.run
  const a = r.analysis
  const lines = [
    `ModelTrace 诊断摘要 · ${r.id}`,
    `账号: ${r.accountLabel} | Key: ${r.clientKeyName} | 请求模型: ${r.modelId}`,
    `状态: ${statusLabel(r.status)} | 有效样本: ${r.validSequences.length}/${r.targetValid} | 尝试: ${r.attempts.length}/${r.targetValid + r.retryBudget}`,
    `指纹库: ${r.bankSource === 'override' ? '热更新' : '内置'} (${r.bankCommit.slice(0, 7)}) | 档位: ${operatingPointLabel(r.operatingPoint)} | 思考: ${r.reasoningEffort || 'low'}`,
  ]
  if (a) {
    lines.push(
      `结论: ${a.decision === 'accept' ? `更接近 ${a.acceptedModelName}` : `暂不归因（${a.rejectReasonZh ?? '未达显著优势阈值'}）`}`,
      `首选候选: ${a.predictionName} (${formatPct(a.probability)}, 库内 ${formatPct(a.inLibraryProbability)}) | 未知来源 U: ${formatPct(a.unknownProbability)}`,
      `家族概率: ${a.familyProbabilities.map(f => `${f.displayName} ${formatPct(f.probability)}`).join(' / ')}`,
    )
  }
  try {
    await navigator.clipboard.writeText(lines.join('\n'))
    copied.value = true
    setTimeout(() => {
      copied.value = false
    }, 2000)
  }
  catch {
    // 沙箱禁止剪贴板时静默忽略
  }
}
</script>

<template>
  <ZCard>
    <template #header>
      <div class="flex flex-wrap items-center justify-between gap-3">
        <div>
          <div class="flex flex-wrap items-center gap-2">
            <h2>{{ run.accountLabel }}</h2>
            <ZTag :type="statusTagType(run.status)" size="small">
              {{ statusLabel(run.status) }}
            </ZTag>
            <ZTag size="small">ModelTrace</ZTag>
            <ZTag size="small" type="info">{{ operatingPointLabel(run.operatingPoint) }}</ZTag>
          </div>
          <p class="subtitle">
            {{ run.modelId }} <span class="mx-1">→</span> 统一候选库 · 3 轮固定
          </p>
        </div>

        <div class="flex flex-wrap items-center gap-2">
          <ZIconButton
            aria-label="刷新当前任务"
            :disabled="controlBusy || stepping"
            @click="emit('refresh')"
          >
            <RefreshCw class="size-4" />
          </ZIconButton>
          <template v-if="!finished">
            <ZButton
              v-if="stepping || run.status === 'running'"
              size="small"
              :disabled="controlBusy"
              @click="emit('pause', run.id)"
            >
              <Pause class="mr-1 size-4" />当前题完成后暂停
            </ZButton>
            <ZButton
              v-else
              size="small"
              type="primary"
              :disabled="controlBusy"
              @click="emit('resume', run.id)"
            >
              <Play class="mr-1 size-4" />继续检测
            </ZButton>
            <ZButton
              size="small"
              :disabled="controlBusy"
              @click="emit('stop', run.id)"
            >
              <Square class="mr-1 size-3" />结束检测
            </ZButton>
          </template>
        </div>
      </div>
    </template>

    <!-- 4 列进度与关键事实 -->
    <div class="progress-facts">
      <div>
        <span>有效样本</span>
        <strong>{{ validCount }} <small>/ {{ run.targetValid }}</small></strong>
      </div>
      <div>
        <span>尝试（含重试）</span>
        <strong>{{ run.attempts.length }} <small>/ {{ run.targetValid + run.retryBudget }}</small></strong>
      </div>
      <div>
        <span>失败 / 不足</span>
        <strong>{{ failures }}</strong>
      </div>
      <div>
        <span>检测结论</span>
        <strong class="verdict-text">{{ verdictText }}</strong>
      </div>
    </div>

    <progress
      class="sample-progress"
      :value="validCount"
      :max="run.targetValid"
      aria-label="有效样本进度"
    />

    <p v-if="stepping" role="status" class="muted m-0 text-z-sm">
      当前第 {{ Math.min(run.currentRound + 1, run.targetValid) }} 轮正在请求中；结束或暂停会保留本题的用量与结果。
    </p>
    <p v-else-if="!finished" class="muted m-0 text-z-sm">
      检测未自动运行。点击“继续检测”后，页面会逐轮发送请求。
    </p>
    <p v-if="run.lastError" class="sample-error" role="status">
      最近一次异常：{{ run.lastError }}
    </p>

    <!-- 报告视图切换 -->
    <div class="mt-5 mb-4 flex flex-wrap items-center justify-between gap-3">
      <ZSegmented
        v-model="reportView"
        aria-label="报告视图"
        :options="[
          { value: 'fingerprint', label: '指纹报告' },
          { value: 'samples', label: '请求明细' },
        ]"
      />
      <div class="flex flex-wrap items-center gap-3">
        <span class="muted text-z-xs">
          {{ formatTime(run.updatedAtMs) }} 更新 · {{ run.clientKeyName }}
        </span>
        <ZButton size="small" @click="copyDiagnosticSummary">
          <Copy class="mr-1 size-3.5" />{{ copied ? '已复制摘要' : '复制诊断摘要' }}
        </ZButton>
      </div>
    </div>

    <!-- 指纹报告双栏 -->
    <div v-if="reportView === 'fingerprint'" class="report-grid">
      <div>
        <div class="flex items-center justify-between gap-2">
          <p class="mt-0 mb-2 text-z-sm font-semibold">
            {{ showAllCandidates ? `全部 ${analysis?.results.length ?? 0} 候选` : '前 5 候选' }} · 联合后验概率
            <span class="muted font-normal">（不是正确率）</span>
          </p>
          <ZButton
            v-if="(analysis?.results.length ?? 0) > 5"
            size="small"
            text
            @click="showAllCandidates = !showAllCandidates"
          >
            {{ showAllCandidates ? '仅看前 5' : `展开全部 ${analysis?.results.length}` }}
          </ZButton>
        </div>

        <p v-if="!visibleCandidates.length" class="muted text-z-sm">
          还没有有效样本
        </p>

        <div v-for="item in visibleCandidates" :key="item.modelId" class="candidate">
          <div class="flex justify-between gap-3 text-z-sm">
            <span class="break-all">
              {{ item.displayName }}
              <span class="muted text-z-xs">({{ item.familyName }})</span>
            </span>
            <span class="font-mono">{{ formatPct(item.probability) }}</span>
          </div>
          <div class="candidate-track">
            <div :style="{ width: `${Math.max(0, Math.min(100, item.probability * 100))}%` }" />
          </div>
        </div>

        <div v-if="analysis" class="baseline-meta mt-4">
          <template v-for="family in analysis.familyProbabilities" :key="family.family">
            <span>{{ family.displayName }} 家族</span>
            <strong>{{ formatPct(family.probability) }}</strong>
          </template>
          <span>未知来源 U</span>
          <strong>{{ formatPct(analysis.unknownProbability) }}</strong>
        </div>
      </div>

      <div class="report-note">
        <ShieldCheck class="mb-2 size-5 text-z-text-secondary" />
        <strong>{{ verdictText }}</strong>

        <template v-if="analysis">
          <p v-if="analysis.decision !== 'accept' && analysis.rejectReasonZh">
            {{ analysis.rejectReasonZh }}
          </p>
          <p v-else>
            首选候选 {{ analysis.predictionName }}，联合后验 {{ formatPct(analysis.probability) }}，库内条件概率
            {{ formatPct(analysis.inLibraryProbability) }}。
          </p>

          <div class="my-2 flex flex-wrap gap-1.5">
            <ZTag :type="analysis.decisionChecks.tauAbs ? 'success' : 'warning'" size="small">
              τ_abs {{ formatPct(analysis.probability) }} ≥ {{ formatPct(analysis.thresholds.tauAbs) }}
            </ZTag>
            <ZTag :type="analysis.decisionChecks.domRival ? 'success' : 'warning'" size="small">
              次选比 {{ formatRatio(analysis.rivalDominanceRatio) }} ≥ {{ analysis.thresholds.domRival }}×
            </ZTag>
            <ZTag :type="analysis.decisionChecks.domU ? 'success' : 'warning'" size="small">
              未知比 {{ formatRatio(analysis.unknownDominanceRatio) }} ≥ {{ analysis.thresholds.domU }}×
            </ZTag>
          </div>
        </template>

        <p>
          ModelTrace 在冻结的统一候选库内比较，库外模型若未达到显著优势阈值会被拒判；结果仅反映当前账号、代理与模型映射链路的行为分布，不是官方身份认证。
        </p>
        <p class="mb-1 text-z-xs">
          ModelTrace v6 · {{ run.bankSource === 'override' ? '热更新指纹库' : '内置指纹库' }} · 冻结提交
        </p>
        <code class="baseline-hash">{{ run.bankCommit }}</code>
      </div>
    </div>

    <!-- 请求明细表 -->
    <div v-else class="overflow-x-auto">
      <table class="data-table">
        <thead>
          <tr>
            <th>#</th>
            <th>轮次</th>
            <th>状态</th>
            <th>回答 / 错误</th>
            <th>请求 ID</th>
            <th>耗时</th>
          </tr>
        </thead>
        <tbody>
          <tr v-if="!run.attempts.length">
            <td colspan="6" class="muted py-6 text-center">
              尚未发起检测请求
            </td>
          </tr>
          <tr v-for="item in run.attempts" :key="item.attempt">
            <td>{{ item.attempt }}</td>
            <td class="font-mono">第 {{ item.round + 1 }} 轮</td>
            <td>
              <ZTag :type="outcomeTagType(item.outcome)" size="small">
                {{ outcomeLabel(item.outcome) }}
              </ZTag>
            </td>
            <td>
              <span class="sample-answer">
                <template v-if="item.errorMessage">{{ item.errorMessage }}</template>
                <template v-else>
                  解析 {{ item.parsedCount }} / 期望 {{ item.expectedCount }}（阈值 ≥ {{ item.minimumCount }}）
                  <span v-if="item.responseModel" class="muted"> · 返回 {{ item.responseModel }}</span>
                </template>
              </span>
            </td>
            <td class="font-mono text-z-xs">{{ item.requestId || '—' }}</td>
            <td class="font-mono text-z-xs">{{ (item.durationMs / 1000).toFixed(1) }}s</td>
          </tr>
        </tbody>
      </table>
    </div>
  </ZCard>
</template>
