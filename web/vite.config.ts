import react from '@vitejs/plugin-react';
import { defineConfig } from 'vite';

/**
 * While the page is being worked on, `xfdr ui --no-open --port 7878` answers it.
 * It refuses other sites, so it must see the address the browser sees.
 */
const program = { target: 'http://127.0.0.1:7878', changeOrigin: false };

export default defineConfig({
  plugins: [react()],
  build: {
    // `build.rs` of this crate puts the folder into the binary.
    outDir: '../crates/xfdr/assets/web',
    emptyOutDir: true,
    // Nothing is inlined: the page is allowed only what comes from the program.
    assetsInlineLimit: 0,
  },
  server: {
    port: 5175,
    proxy: Object.fromEntries(['/api', '/open'].map((path) => [path, program])),
  },
});
