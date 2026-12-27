<script setup lang="ts">
import type { BankUpdateCheck, Snapshot } from './api'
import { ZButton, ZCard, ZConfigProvider, ZEmpty, ZSelect } from '@codex-proxy/ui'
import { zhHans } from '@codex-proxy/ui/locale'
import { computed, onMounted, shallowRef, watch } from 'vue'
import { checkBankUpdate, fetchModels, fetchSnapshot } from './api'

const snapshot = shallowRef<Snapshot | null>(null)
const loading = shallowRef(true)
const error = shallowRef('')
const accountId = shallowRef('')
const clientKeyId = shallowRef('')
const modelId = shallowRef('')
const models = shallowRef<string[]>([])
const modelsLoading = shallowRef(false)
const checkingUpdate = shallowRef(false)
const updateCheck = shallowRef<BankUpdateCheck | null>(null)
const updateError = shallowRef('')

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

async function loadSnapshot() {
  loading.value = true
  error.value = ''
  try {
    snapshot.value = await fetchSnapshot()
    accountId.value
      = snapshot.value.accounts.find(account => account.enabled)?.accountId ?? ''
    clientKeyId.value = snapshot.value.keys.find(key => key.enabled)?.id ?? ''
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

async function onCheckUpdate() {
  checkingUpdate.value = true
  updateError.value = ''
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

function shortCommit(commit: string): string {
  return commit.slice(0, 7)
}

onMounted(loadSnapshot)
</script>

<template>
  <ZConfigProvider :locale="zhHans">
    <main
      class="flex min-w-0 flex-col gap-4 font-sans text-z-text"
      style="min-height: inherit"
    >
      <div
        v-if="error"
        class="rounded-z bg-z-warning-container px-3 py-2 text-z-sm text-z-warning-on-container"
        role="alert"
      >
        {{ error }}
      </div>

      <ZCard header="检测设置">
        <div class="grid gap-3 md:grid-cols-3">
          <label class="grid gap-1.5">
            <span class="text-z-xs text-z-text-secondary">账号</span>
            <ZSelect
              v-model="accountId"
              :options="accountOptions"
              :disabled="loading || !accountOptions.length"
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
              :disabled="loading || !keyOptions.length"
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
              :disabled="modelsLoading || !modelOptions.length"
              :placeholder="modelsLoading ? '正在读取模型' : '暂无可用模型'"
              empty-text="暂无可用模型"
              aria-label="请求模型"
            />
          </label>
        </div>
        <div class="mt-4 flex flex-wrap items-center gap-3">
          <ZButton type="primary" disabled>
            开始检测
          </ZButton>
          <span class="text-z-xs text-z-text-tertiary">
            检测执行开发中：固定 3 轮 ModelTrace 数字选择，满 3 个有效样本给出结论。
          </span>
        </div>
      </ZCard>

      <ZCard header="指纹库">
        <div v-if="bank" class="grid gap-2 text-z-sm">
          <p class="m-0">
            {{ bank.methodName }} · {{ bank.modelCount }} 个候选模型 · 构建于
            {{ bank.builtAt }}
          </p>
          <p class="m-0 text-z-text-secondary">
            内置版本 {{ shortCommit(bank.sourceCommit) }}（{{ bank.schema }}），来源
            ModelTrace。更新只在点击检查后进行，不会自动下载。
          </p>
          <div class="flex flex-wrap items-center gap-3">
            <ZButton :disabled="checkingUpdate" @click="onCheckUpdate">
              {{ checkingUpdate ? '正在检查…' : '检查更新' }}
            </ZButton>
            <span v-if="updateError" class="text-z-sm text-z-warning-on-container">
              {{ updateError }}
            </span>
            <span v-else-if="updateCheck && !updateCheck.updateAvailable" class="text-z-sm">
              已是上游最新指纹库（{{ shortCommit(updateCheck.latestCommit) }}）。
            </span>
            <span v-else-if="updateCheck" class="text-z-sm">
              上游有新指纹库 {{ shortCommit(updateCheck.latestCommit) }}
              <template v-if="updateCheck.latestMessage">
                · {{ updateCheck.latestMessage }}
              </template>
              。下载替换将在后续版本提供，当前可随插件升级更新。
            </span>
          </div>
        </div>
        <p v-else class="m-0 text-z-sm text-z-text-secondary">
          {{ loading ? '正在读取指纹库信息…' : '指纹库信息不可用' }}
        </p>
      </ZCard>

      <ZCard header="检测历史">
        <ZEmpty description="暂无检测记录" />
      </ZCard>
    </main>
  </ZConfigProvider>
</template>
