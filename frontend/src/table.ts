import type { AccountSummary, Analysis, BankModel, RunRecord } from './api'

export type ResultLabel = '未降智' | '降智' | '—'

function normalizeModel(value: string): string {
  return value
    .normalize('NFKC')
    .trim()
    .toLowerCase()
    .replace(/^openai\//, '')
    .replace(/[\s_.-]+/g, '-')
    .replace(/^-|-$/g, '')
}

export function modelMatches(run: RunRecord, analysis: Analysis, bankModels: BankModel[] = []): boolean {
  const requested = normalizeModel(run.modelId)
  const accepted = normalizeModel(analysis.acceptedModel ?? '')
  const acceptedName = normalizeModel(analysis.acceptedModelName ?? '')
  if (!requested)
    return false
  if ((accepted && requested === accepted) || (acceptedName && requested === acceptedName))
    return true

  const candidates = [
    ...(analysis.results ?? []).map(item => ({ id: item.modelId, name: item.displayName })),
    ...bankModels.map(item => ({ id: item.id, name: item.displayName })),
  ]
  const requestedById = candidates.filter(item => normalizeModel(item.id) === requested)
  const requestedModels = requestedById.length
    ? requestedById
    : candidates.filter(item => normalizeModel(item.name) === requested)
  return requestedModels.some((item) => {
    const id = normalizeModel(item.id)
    const name = normalizeModel(item.name)
    if (accepted && id === accepted)
      return true
    return Boolean(acceptedName && name === acceptedName)
  })
}

export function planLabel(account: AccountSummary): string {
  return account.planType?.trim() || '—'
}

export function accountGroups(account: AccountSummary): string[] {
  return (account.groupIds ?? []).filter(group => group.trim().length > 0)
}

export function groupName(account: AccountSummary, id: string): string {
  return account.groups?.find(group => group.id === id)?.name.trim() || id
}

export function groupLabel(account: AccountSummary): string {
  const groups = accountGroups(account)
  return groups.length ? groups.map(id => groupName(account, id)).join('、') : '—'
}

export const collator = new Intl.Collator('zh-CN', { numeric: true, sensitivity: 'base' })
