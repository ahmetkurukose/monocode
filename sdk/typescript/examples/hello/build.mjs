// Bundles src/main.ts into dist/main.js, the one ES module SOCode runs
// (docs/native/plugins/authoring.md §3). Run with `node build.mjs` after
// `npm install`.
import { build } from "esbuild";

await build({
  entryPoints: ["src/main.ts"],
  bundle: true,
  format: "esm",
  platform: "neutral",
  target: "es2023",
  outfile: "dist/main.js",
  logLevel: "info",
});
