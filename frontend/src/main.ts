import { applyTheme, createTheme } from '@codex-proxy/ui/theme'
import { createApp } from 'vue'
import App from './App.vue'
import '@codex-proxy/ui/styles.css'
import './styles/index.css'

function syncTheme() {
  const scheme = window.codexProxyPlugin?.theme ?? 'light'
  applyTheme(document.documentElement, createTheme({ scheme }))
}

syncTheme()
window.addEventListener('codex-proxy-themechange', syncTheme)
createApp(App).mount('#app')
