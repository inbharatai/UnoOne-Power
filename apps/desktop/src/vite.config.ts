import { defineConfig } from 'vite'
import react from '@vitejs/plugin-react'

// https://vite.dev/config/
export default defineConfig(({ command, mode }) => ({
  define: {
    __LAB_CONTROLS__: JSON.stringify((command === 'serve' || (command === 'build' && mode === 'qualification')) && process.env.UNOONE_LAB_UI === '1'),
    __SMARTBRIDGE_UI__: JSON.stringify(process.env.UNOONE_SMARTBRIDGE_UI !== '0'),
  },
  plugins: [react()],
  // Prevent vite from obscuring rust errors
  clearScreen: false,
  // Tauri expects a fixed port, fail if that port is not available
  server: {
    port: 5173,
    strictPort: true,
  },
  // To access the Tauri environment variables set by the CLI with information about the current target
  envPrefix: ['VITE_', 'TAURI_*'],
  build: {
    // Tauri uses Chromium on Windows and WebKit on macOS and Linux
    target: process.env.TAURI_PLATFORM === 'windows' ? 'chrome105' : 'safari15',
    // Don't minify for debug builds
    minify: !process.env.TAURI_DEBUG ? 'esbuild' : false,
    // Produce sourcemaps for debug builds
    sourcemap: !!process.env.TAURI_DEBUG,
  },
}))
