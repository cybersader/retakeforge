/// <reference types="vite/client" />

interface ImportMetaEnv {
  readonly VITE_UI?: "forge" | "legacy";
  readonly VITE_DATA?: "live" | "sim" | "demo";
}

interface ImportMeta {
  readonly env: ImportMetaEnv;
}
