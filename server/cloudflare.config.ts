import { bindings, defineConfig } from "cf/config";

export default defineConfig({
  worker: {
    name: "aic-upload",
    compatibilityDate: "2026-10-01",
    entrypoint: "./src/index.ts",
    workersDev: true,
    previewUrls: false,
    env: {
      BUCKET: bindings.r2({ name: "aic-uploads" }),
      UPLOAD_KEY: bindings.secret(),
      // EMAIL_DOMAIN: bindings.text("company.com"),
    },
  },
});
