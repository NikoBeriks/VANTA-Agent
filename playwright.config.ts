import { defineConfig } from '@playwright/test';

export default defineConfig({
  timeout: 60000,
  workers: 1,
  testDir: './tests/ui',
  use: { browserName: 'chromium', baseURL: 'http://127.0.0.1:1421', viewport: { width: 1440, height: 900 } },
  webServer: {
    command: 'node node_modules/vite/bin/vite.js preview --host 127.0.0.1 --port 1421 --strictPort',
    url: 'http://127.0.0.1:1421',
    reuseExistingServer: !process.env.CI,
  },
});
