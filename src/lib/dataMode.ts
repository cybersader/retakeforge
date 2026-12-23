import { hasTauri } from "./globalKeymap";

export type DataMode = "live" | "sim" | "demo";

const validData = (value: string | null | undefined): value is DataMode =>
  value === "live" || value === "sim" || value === "demo";

/** One boot/feature availability rule: explicit URL, then environment, then host default. */
export function resolveDataMode(query: string | null, env: string | undefined, inTauri: boolean): DataMode {
  return validData(query) ? query : validData(env) ? env : inTauri ? "live" : "demo";
}

export function currentDataMode(): DataMode {
  return resolveDataMode(new URLSearchParams(location.search).get("data"), import.meta.env.VITE_DATA, hasTauri());
}
