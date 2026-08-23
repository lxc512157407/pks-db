import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

// PKS-DB Dashboard
// 开发时代理到 pks-db HTTP 服务器（默认 127.0.0.1:3000；PKS_API_TARGET 可覆盖，
// 例：PKS_API_TARGET=http://127.0.0.1:18321 pnpm dev）
const apiTarget = process.env.PKS_API_TARGET || 'http://127.0.0.1:3000'

export default defineConfig({
  plugins: [react()],
  server: {
    port: 5173,
    proxy: {
      '/dsqp': { target: apiTarget, changeOrigin: true },
      '/mcp': { target: apiTarget, changeOrigin: true },
      '/sql': { target: apiTarget, changeOrigin: true },
      '/api': { target: apiTarget, changeOrigin: true },
      '/health': { target: apiTarget, changeOrigin: true },
    },
  },
  build: {
    outDir: 'dist',
    // 单文件打包便于 include_bytes! 嵌入 Rust 二进制
    chunkSizeWarningLimit: 2000,
  },
})
