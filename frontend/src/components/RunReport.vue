<script setup lang="ts">
import type { AttemptOutcome, RunRecord, RunStatus } from '../api'
import { ZAlert, ZButton, ZCard, ZProgress, ZTag } from '@codex-proxy/ui'
import { computed, shallowRef } from 'vue'

const props = defineProps<{
  run: RunRecord
  stepping: boolean
}>()

const showAllCandidates = shallowRef(false)
const copied = shallowRef(false)

const validCount = computed(() => props.run.validSequences.length)
const progressPercent = computed(() =>
  Math.min(100, Math.round((validCount.value / Math.max(1, props.run.targetValid)) * 100)),
)
const analysis = computed(() => props.run.analysis ?? null)
const visibleCandidates = computed(() => {
  const list = analysis.value?.results ?? []
  return showAllCandidates.value ? list : list.slice(0, 5)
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

function outcomeLabel(outcome: AttemptOutcome): string {
  switch (outcome) {
    case 'accepted': return '有效'
    case 'insufficient': return '数字不足'
    case 'error': return '错误'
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
    `状态: ${statusLabel(r.status)} | 有效样本: ${r.validSequences.length}/${r.targetValid} | 重试: ${r.retriesUsed}/${r.retryBudget}`,
    `指纹库: ${r.bankSource === 'override' ? '热更新' : '内置'} (${r.bankCommit.slice(0, 7)}) | 档位: ${operatingPointLabel(r.operatingPoint)}`,
  ]
  if (a) {
    lines.push(
      `结论: ${a.decision === 'accept' ? `确认归因 -> ${a.acceptedModelName}` : `暂不归因（${a.rejectReasonZh ?? '未达阈值'}）`}`,
      `首选候选: ${a.predictionName} (${formatPct(a.probability)}, 库内 ${formatPct(a.inLibraryProbability)}) | 未知来源 U: ${formatPct(a.unknownProbability)}`,
      `家族概率: ${a.familyProbabilities.map(f => `${f.displayName} ${formatPct(f.probability)}`).join(' / ')}`,
      `判定条件: τ_abs(${a.decisionChecks.tauAbs ? '通过' : '未过'}) dom_rival(${formatRatio(a.rivalDominanceRatio)}/${a.thresholds.domRival}× ${a.decisionChecks.domRival ? '通过' : '未过'}) dom_u(${formatRatio(a.unknownDominanceRatio)}/${a.thresholds.domU}× ${a.decisionChecks.domU ? '通过' : '未过'})`,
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
    // 宿主沙箱禁止剪贴板时静默忽略
  }
}
</script>

<template>
  <ZCard>
    <template #header>
      <div class="flex flex-wrap items-center justify-between gap-2">
        <div class="flex flex-wrap items-center gap-2">
          <span class="font-medium">
            {{ run.status === 'running' ? '实时归因' : '检测报告' }}
          </span>
          <ZTag :type="statusTagType(run.status)" size="small">
            {{ statusLabel(run.status) }}
          </ZTag>
          <span class="text-z-xs text-z-text-secondary">
            {{ run.accountLabel }} · {{ run.modelId }}
          </span>
        </div>
        <div class="flex items-center gap-2">
          <ZButton size="small" @click="copyDiagnosticSummary">
            {{ copied ? '已复制摘要' : '复制诊断摘要' }}
          </ZButton>
        </div>
      </div>
    </template>

    <div class="grid gap-4 text-z-sm">
      <!-- 进度与元信息 -->
      <div class="grid gap-2">
        <div class="flex flex-wrap items-center justify-between gap-2 text-z-xs text-z-text-secondary">
          <span>
            有效样本 {{ validCount }} / {{ run.targetValid }} ·
            重试预算已用 {{ run.retriesUsed }} / {{ run.retryBudget }} ·
            {{ operatingPointLabel(run.operatingPoint) }}
          </span>
          <span>
            指纹库 {{ run.bankSource === 'override' ? '热更新' : '内置' }}
            ({{ run.bankCommit.slice(0, 7) }}) · {{ formatTime(run.createdAtMs) }}
          </span>
        </div>
        <ZProgress
          :percentage="progressPercent"
          :status="run.status === 'completed' ? 'success' : run.status === 'stopped' ? 'warning' : ''"
          :striped="stepping"
          :striped-flow="stepping"
        />
        <p v-if="stepping" class="m-0 text-z-xs text-z-text-secondary">
          正在经宿主原生链路执行第 {{ Math.min(run.currentRound + 1, run.targetValid) }} 轮数字选择探测…
        </p>
      </div>

      <ZAlert
        v-if="run.lastError"
        type="warning"
        :title="run.lastError"
        :closable="false"
        show-icon
      />

      <!-- 归因结论 -->
      <template v-if="analysis">
        <ZAlert
          :type="analysis.decision === 'accept' ? 'success' : 'warning'"
          :closable="false"
          show-icon
        >
          <template #title>
            <span v-if="analysis.decision === 'accept'">
              行为更接近：{{ analysis.acceptedModelName }}（{{ formatPct(analysis.probability) }}）
            </span>
            <span v-else>
              暂不归因 · 首选 {{ analysis.predictionName }}（{{ formatPct(analysis.probability) }}）
            </span>
            <span v-if="validCount < run.targetValid" class="ml-2 text-z-xs font-normal">
              （基于当前 {{ validCount }} 份样本的实时结果，满 {{ run.targetValid }} 份有效样本为最终结论）
            </span>
          </template>
          <div class="mt-1 grid gap-1 text-z-xs">
            <p v-if="analysis.decision !== 'accept' && analysis.rejectReasonZh" class="m-0">
              拒判说明：{{ analysis.rejectReasonZh }}
            </p>
            <p class="m-0">
              主家族 {{ analysis.familyPredictionName }}（{{ formatPct(analysis.familyProbability) }}） ·
              库内条件概率 {{ formatPct(analysis.inLibraryProbability) }} ·
              未知来源 U {{ formatPct(analysis.unknownProbability) }}
            </p>
            <div class="mt-1 flex flex-wrap gap-2">
              <ZTag :type="analysis.decisionChecks.tauAbs ? 'success' : 'warning'" size="small">
                绝对概率 {{ formatPct(analysis.probability) }} ≥ {{ formatPct(analysis.thresholds.tauAbs) }}
              </ZTag>
              <ZTag :type="analysis.decisionChecks.domRival ? 'success' : 'warning'" size="small">
                领先次选 {{ formatRatio(analysis.rivalDominanceRatio) }} ≥ {{ analysis.thresholds.domRival }}×
              </ZTag>
              <ZTag :type="analysis.decisionChecks.domU ? 'success' : 'warning'" size="small">
                领先未知 {{ formatRatio(analysis.unknownDominanceRatio) }} ≥ {{ analysis.thresholds.domU }}×
              </ZTag>
            </div>
          </div>
        </ZAlert>

        <!-- 家族概率 -->
        <div class="grid gap-2">
          <div class="text-z-xs font-medium text-z-text-secondary">
            模型家族分布
          </div>
          <div class="grid gap-2 md:grid-cols-2">
            <div
              v-for="fam in analysis.familyProbabilities"
              :key="fam.family"
              class="rounded-z border border-z-border px-3 py-2"
            >
              <div class="mb-1 flex items-center justify-between text-z-xs">
                <span class="font-medium">{{ fam.displayName }}</span>
                <span>{{ formatPct(fam.probability) }}</span>
              </div>
              <ZProgress
                :percentage="Math.round(fam.probability * 100)"
                :show-text="false"
                :stroke-width="6"
              />
            </div>
          </div>
        </div>

        <!-- 候选模型排名 -->
        <div class="grid gap-2">
          <div class="flex items-center justify-between">
            <span class="text-z-xs font-medium text-z-text-secondary">
              候选模型排名（{{ visibleCandidates.length }} / {{ analysis.results.length }}）
            </span>
            <ZButton
              v-if="analysis.results.length > 5"
              size="small"
              text
              @click="showAllCandidates = !showAllCandidates"
            >
              {{ showAllCandidates ? '仅看前 5 名' : `展开全部 ${analysis.results.length} 个候选` }}
            </ZButton>
          </div>
          <div class="overflow-x-auto rounded-z border border-z-border">
            <table class="w-full border-collapse text-left text-z-xs">
              <thead>
                <tr class="border-b border-z-border text-z-text-secondary">
                  <th class="px-3 py-2 font-medium">#</th>
                  <th class="px-3 py-2 font-medium">候选模型</th>
                  <th class="px-3 py-2 font-medium">家族</th>
                  <th class="px-3 py-2 font-medium">联合后验</th>
                  <th class="px-3 py-2 font-medium">库内概率</th>
                  <th class="px-3 py-2 font-medium">分布相似度</th>
                </tr>
              </thead>
              <tbody>
                <tr
                  v-for="(item, idx) in visibleCandidates"
                  :key="item.modelId"
                  class="border-b border-z-border last:border-b-0"
                >
                  <td class="px-3 py-2 text-z-text-tertiary">{{ idx + 1 }}</td>
                  <td class="px-3 py-2 font-medium">
                    {{ item.displayName }}
                    <span class="ml-1 text-z-text-tertiary">{{ item.modelId }}</span>
                  </td>
                  <td class="px-3 py-2">
                    <ZTag size="small" type="info">{{ item.familyName }}</ZTag>
                  </td>
                  <td class="px-3 py-2 font-medium">{{ formatPct(item.probability) }}</td>
                  <td class="px-3 py-2">{{ formatPct(item.inLibraryProbability) }}</td>
                  <td class="px-3 py-2">{{ formatPct(item.profileSimilarity) }}</td>
                </tr>
              </tbody>
            </table>
          </div>
        </div>
      </template>

      <!-- 每轮探测明细 -->
      <div v-if="run.attempts.length" class="grid gap-2">
        <div class="text-z-xs font-medium text-z-text-secondary">
          探测轮次明细（共 {{ run.attempts.length }} 次尝试）
        </div>
        <div class="grid gap-1.5">
          <div
            v-for="item in run.attempts"
            :key="item.attempt"
            class="flex flex-wrap items-center justify-between gap-2 rounded-z border border-z-border px-3 py-2 text-z-xs"
          >
            <div class="flex flex-wrap items-center gap-2">
              <span class="font-medium">尝试 #{{ item.attempt }} · 第 {{ item.round + 1 }} 轮</span>
              <ZTag :type="outcomeTagType(item.outcome)" size="small">
                {{ outcomeLabel(item.outcome) }}
              </ZTag>
              <span class="text-z-text-secondary">
                解析 {{ item.parsedCount }} / 期望 {{ item.expectedCount }}（阈值 ≥ {{ item.minimumCount }}）
              </span>
              <span v-if="item.responseModel" class="text-z-text-tertiary">
                返回模型 {{ item.responseModel }}
              </span>
            </div>
            <div class="text-z-text-tertiary">
              {{ (item.durationMs / 1000).toFixed(1) }}s
            </div>
            <p v-if="item.errorMessage" class="m-0 w-full text-z-warning-on-container">
              {{ item.errorMessage }}
            </p>
          </div>
        </div>
      </div>

      <p class="m-0 text-z-xs text-z-text-tertiary">
        提示：报告反映当前宿主账号、代理链路与模型映射下的行为分布，结果仅供参考，不代表官方模型身份认证。
      </p>
    </div>
  </ZCard>
</template>
