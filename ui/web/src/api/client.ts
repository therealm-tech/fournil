import type { z } from "zod";
import { logger } from "../log";

/** A failed API call: its HTTP status, and the problem's `type` when the body had one. */
export class ApiError extends Error {
  constructor(
    readonly status: number,
    readonly kind: string | undefined,
  ) {
    super(`the API answered ${status}${kind ? ` (${kind})` : ""}`);
    this.name = "ApiError";
  }
}

export type Query = Record<string, string | number | boolean | null | undefined>;

/** Percent-encodes each segment, as the API wants its opaque ids. */
export function apiPath(...segments: string[]): string {
  return `/api/v1/${segments.map(encodeURIComponent).join("/")}`;
}

export function withQuery(path: string, query: Query = {}): string {
  const params = new URLSearchParams();
  for (const [key, value] of Object.entries(query)) {
    if (value !== undefined && value !== null && value !== "") {
      params.set(key, String(value));
    }
  }
  const search = params.toString();
  return search ? `${path}?${search}` : path;
}

async function problemType(response: Response): Promise<string | undefined> {
  try {
    const body: unknown = await response.json();
    if (body !== null && typeof body === "object" && "type" in body) {
      return String(body.type);
    }
  } catch {
    return undefined;
  }
  return undefined;
}

/** Reads a resource, and checks that it has the shape the contract gives it. */
export async function getJson<Schema extends z.ZodType>(
  url: string,
  schema: Schema,
  signal?: AbortSignal,
): Promise<z.infer<Schema>> {
  const response = await fetch(url, {
    credentials: "same-origin",
    headers: { Accept: "application/json" },
    ...(signal ? { signal } : {}),
  });
  if (!response.ok) {
    const error = new ApiError(response.status, await problemType(response));
    logger.debug("api.failed", { url, status: response.status, kind: error.kind });
    throw error;
  }
  const parsed = schema.safeParse(await response.json());
  if (!parsed.success) {
    logger.error("api.unexpected_shape", { url, issues: parsed.error.issues });
    throw parsed.error;
  }
  return parsed.data;
}

/** Sends `body` as JSON, and checks that the answer has the shape the contract gives it. */
export async function postJson<Schema extends z.ZodType>(
  url: string,
  body: unknown,
  schema: Schema,
): Promise<z.infer<Schema>> {
  const response = await fetch(url, {
    method: "POST",
    credentials: "same-origin",
    headers: { Accept: "application/json", "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  if (!response.ok) {
    const error = new ApiError(response.status, await problemType(response));
    logger.debug("api.failed", { url, status: response.status, kind: error.kind });
    throw error;
  }
  const parsed = schema.safeParse(await response.json());
  if (!parsed.success) {
    logger.error("api.unexpected_shape", { url, issues: parsed.error.issues });
    throw parsed.error;
  }
  return parsed.data;
}

export async function deleteSession(): Promise<void> {
  await fetch("/api/v1/session", { method: "DELETE", credentials: "same-origin" });
}
