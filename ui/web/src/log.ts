export type Level = "debug" | "info" | "warn" | "error";

const rank: Record<Level, number> = { debug: 0, info: 1, warn: 2, error: 3 };

type Fields = Record<string, unknown>;

let threshold: Level = "warn";

export function configureLogger(level: Level): void {
  threshold = level;
}

function write(level: Level, event: string, fields: Fields): void {
  if (rank[level] < rank[threshold]) {
    return;
  }
  // biome-ignore lint/suspicious/noConsole: the one place the UI writes to the console
  console[level]({ level, event, ...fields });
}

export const logger = {
  debug: (event: string, fields: Fields = {}) => write("debug", event, fields),
  info: (event: string, fields: Fields = {}) => write("info", event, fields),
  warn: (event: string, fields: Fields = {}) => write("warn", event, fields),
  error: (event: string, fields: Fields = {}) => write("error", event, fields),
};
