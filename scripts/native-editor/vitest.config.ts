import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    environment: "node",
    // The TypeScript the app embeds: its editor analysis and settings arcade.
    include: ["src/**/*.test.ts", "../native-settings/src/**/*.test.ts"],
  },
  // The arcade's sources live beside this package and use its dependencies.
  server: { fs: { allow: [".."] } },
});
