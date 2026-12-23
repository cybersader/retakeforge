import { createSignal, createRoot, createEffect } from "solid-js";

/**
 * App-wide theme controller driving `<html data-theme>`. "system" follows the OS via
 * `@media (prefers-color-scheme)` in styles.css. Persisted to localStorage inside a
 * top-level `createRoot` so it runs for the lifetime of the app.
 */
export type Theme = "dark" | "light" | "system";

const stored = (typeof localStorage !== "undefined" && (localStorage.getItem("rf-theme") as Theme)) || "dark";
const [theme, setTheme] = createSignal<Theme>(stored);

createRoot(() => {
  createEffect(() => {
    document.documentElement.dataset.theme = theme();
    try {
      localStorage.setItem("rf-theme", theme());
    } catch {
      /* ignore (private mode) */
    }
  });
});

export { theme, setTheme };
