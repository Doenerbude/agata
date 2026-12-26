import tailwindcss from '@tailwindcss/vite'
import react from '@vitejs/plugin-react'
import { defineConfig } from 'vite'

// Dev: the UI runs on :5173 and proxies API calls to the engine on :8080. The short form
// ('/api': 'http://…') would change the Host header, and the engine then refuses requests
// with an Origin, because the two do not fit together (ADR-0069).
const engine = { target: 'http://127.0.0.1:8080', changeOrigin: false }

export default defineConfig({
  plugins: [react(), tailwindcss()],
  // Small files stay files: the policy of the server blocks `data:` (ADR-0008).
  build: { assetsInlineLimit: 0 },
  server: {
    proxy: {
      '/api': engine,
      '/health': engine,
      '/engine-rest': engine,
    },
  },
})
