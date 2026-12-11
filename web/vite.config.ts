import { svelte } from '@sveltejs/vite-plugin-svelte'
import { defineConfig } from 'vitest/config'

// https://vite.dev/config/
export default defineConfig({
  plugins: [svelte()],
  server: {
    // changeOrigin: the backend only accepts Host 127.0.0.1:<port> or localhost:<port>.
    // The computers routes refuse a foreign Origin too; the dev page's is localhost:5173.
    proxy: {
      '/api': { target: 'http://127.0.0.1:7878', changeOrigin: true, headers: { origin: 'http://127.0.0.1:7878' } },
      // The websocket route refuses a foreign Origin; the dev page's is localhost:5173.
      '/ws': {
        target: 'http://127.0.0.1:7878',
        ws: true,
        changeOrigin: true,
        headers: { origin: 'http://127.0.0.1:7878' },
      },
    },
  },
  // css.include: vitest otherwise empties a .css file, even with ?raw (theme.test.ts reads app.css).
  test: { include: ['src/**/*.test.ts'], css: { include: /.+/ } },
})
