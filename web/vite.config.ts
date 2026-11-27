import { svelte } from '@sveltejs/vite-plugin-svelte'
import { defineConfig } from 'vitest/config'

// https://vite.dev/config/
export default defineConfig({
  plugins: [svelte()],
  server: {
    // changeOrigin: the backend only accepts Host 127.0.0.1:<port> or localhost:<port>.
    proxy: {
      '/api': { target: 'http://127.0.0.1:7878', changeOrigin: true },
      // The websocket route refuses a foreign Origin; the dev page's is localhost:5173.
      '/ws': {
        target: 'http://127.0.0.1:7878',
        ws: true,
        changeOrigin: true,
        headers: { origin: 'http://127.0.0.1:7878' },
      },
    },
  },
  test: { include: ['src/**/*.test.ts'] },
})
