import CodexProxyUI from '@codex-proxy/ui/vite'
import tailwindcss from '@tailwindcss/vite'
import vue from '@vitejs/plugin-vue'
import { defineConfig } from 'vite'

export default defineConfig({
  base: './',
  plugins: [
    vue(),
    tailwindcss(),
    CodexProxyUI(),
    {
      name: 'plugin-classic-script',
      // 宿主隔离页只接受经典脚本；HTML 和资源引用仍由 Vite 生成。
      transformIndexHtml: {
        order: 'post',
        handler: (html: string) => html.replace('type="module" crossorigin', 'defer'),
      },
    },
  ],
  build: {
    outDir: 'dist',
    modulePreload: false,
    cssCodeSplit: false,
    rolldownOptions: {
      output: {
        format: 'iife',
        codeSplitting: false,
        entryFileNames: 'app.js',
        assetFileNames: 'app.[ext]',
      },
    },
  },
})
