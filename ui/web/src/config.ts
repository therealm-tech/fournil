import type { Level } from "./log";

const levels: readonly Level[] = ["debug", "info", "warn", "error"];

function logLevel(value: string | undefined): Level {
  return levels.find((level) => level === value) ?? "warn";
}

export const config = {
  logLevel: logLevel(import.meta.env.VITE_LOG_LEVEL),
} as const;
