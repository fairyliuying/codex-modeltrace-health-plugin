export interface AccountSummary {
  accountId: string
  name: string
  email: string | null
  planType: string | null
  enabled: boolean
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
}

export interface Snapshot {
  accounts: AccountSummary[]
  keys: KeySummary[]
  bank: BankInfo
}

export interface BankUpdateCheck {
  currentCommit: string
  latestCommit: string
  latestDate: string | null
  latestMessage: string | null
  updateAvailable: boolean
  compareUrl: string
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
