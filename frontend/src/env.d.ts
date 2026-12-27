/// <reference types="vite/client" />

interface PluginBridgeReply {
  status: number
  contentType: string
  body: ArrayBuffer
}

interface PluginBridge {
  readonly version: 2
  readonly theme: 'light' | 'dark'
  request: (input: {
    method: string
    path: string
    query?: Record<string, string>
    contentType?: string
    body?: string
  }) => Promise<PluginBridgeReply>
}

interface Window {
  readonly codexProxyPlugin?: PluginBridge
}

declare module '*.vue' {
  import type { DefineComponent } from 'vue'

  const component: DefineComponent<Record<string, never>, Record<string, never>, never>
  export default component
}
