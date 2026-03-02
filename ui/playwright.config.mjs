import { defineConfig, devices } from "@playwright/test";

// One worker: the tests share drives and follow one story from first launch to recovery.
export default defineConfig({
  testDir: "e2e",
  testMatch: "*.spec.mjs",
  workers: 1,
  timeout: 60_000,
  expect: { timeout: 15_000 },
  reporter: [["list"]],
  use: { trace: "retain-on-failure" },
  // The Mac app draws with WebKit and the Windows app with Chromium.
  projects: [
    { name: "chromium", use: devices["Desktop Chrome"] },
    { name: "webkit", use: devices["Desktop Safari"] },
  ],
});
