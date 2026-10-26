import react from '@vitejs/plugin-react';
import { defineConfig } from 'vite';

// The dev server is consumed by the Tauri window at a fixed URL (see
// src-tauri/tauri.conf.json). strictPort keeps that contract honest.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: {
    host: '127.0.0.1',
    port: 5183,
    strictPort: true,
    watch: { ignored: ['**/src-tauri/**', '**/crates/**', '**/target/**'] },
  },
  build: {
    // WebView2 on Windows 11 is well past this; a lower target keeps macOS 12+
    // WKWebView happy without shipping extra polyfills.
    target: 'chrome110',
    sourcemap: false,
  },
});
