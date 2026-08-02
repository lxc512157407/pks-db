import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

// PKS-DB Dashboard
// 开发时代理到 pks-db HTTP 服务器（默认 127.0.0.1:3000）
export default defineConfig({
  plugins: [react()],
  server: {
    port: 5173,
    proxy: {
      '/dsqp': { target: 'http://127.0.0.1:3000', changeOrigin: true },
      '/mcp': { target: 'http://127.0.0.1:3000', changeOrigin: true },
      '/sql': { target: 'http://127.0.0.1:3000', changeOrigin: true },
      '/api': { target: 'http://127.0.0.1:3000', changeOrigin: true },
      '/health': { target: 'http://127.0.0.1:3000', changeOrigin: true },
    },
  },
  build: {
    outDir: 'dist',
    // 单文件打包便于 include_bytes! 嵌入 Rust 二进制
    chunkSizeWarningLimit: 2000,
  },
})
