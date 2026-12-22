import { z } from "zod";
import { workspaceHome } from "./workspace";

/** What the adapter does on a repository; the server refuses an app granted less. */
const PERMISSIONS = {
  actions: "write",
  checks: "read",
  contents: "write",
  issues: "write",
  metadata: "read",
  pull_requests: "write",
  statuses: "read",
  workflows: "write",
} as const;

/** GitHub's limit on an app's name. */
export const APP_NAME_MAX = 34;

/** A GitHub login, as GitHub accepts one: no `..` or `/` that would send the form elsewhere. */
export const ORGANIZATION_PATTERN = "[A-Za-z0-9](-?[A-Za-z0-9]){0,38}";

const STORAGE_KEY = "fournil.githubAppManifest";

const pendingSchema = z.object({ state: z.string(), name: z.string(), slug: z.string() });

/** A manifest sent to GitHub, waiting for the code GitHub hands back. */
export type PendingApp = z.infer<typeof pendingSchema>;

export function callbackPath(slug: string): string {
  return `${workspaceHome(slug)}/connections/github-app`;
}

function randomState(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(32));
  return Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
}

/**
 * Sends the browser to GitHub with the manifest of an app named `name`, for `organization` or
 * the person's own account; GitHub sends it back to `callbackPath(slug)` with a code.
 */
export function createOnGithub(slug: string, name: string, organization: string): void {
  if (organization && !new RegExp(`^${ORGANIZATION_PATTERN}$`).test(organization)) {
    throw new Error(`not a GitHub organization: ${organization}`);
  }
  const origin = window.location.origin;
  const state = randomState();
  const manifest = {
    name,
    url: origin,
    redirect_url: `${origin}${callbackPath(slug)}`,
    public: false,
    hook_attributes: { url: origin, active: false },
    default_permissions: PERMISSIONS,
    default_events: [],
  };
  sessionStorage.setItem(STORAGE_KEY, JSON.stringify({ state, name, slug }));
  const owner = organization
    ? `organizations/${encodeURIComponent(organization)}/settings`
    : "settings";
  const form = document.createElement("form");
  form.method = "post";
  form.action = `https://github.com/${owner}/apps/new?state=${state}`;
  const field = document.createElement("input");
  field.type = "hidden";
  field.name = "manifest";
  field.value = JSON.stringify(manifest);
  form.append(field);
  document.body.append(form);
  form.submit();
}

/** The manifest `slug` sent that GitHub answers for with `state`, once: a second read finds none. */
export function takePending(slug: string, state: string | null): PendingApp | undefined {
  const raw = sessionStorage.getItem(STORAGE_KEY);
  sessionStorage.removeItem(STORAGE_KEY);
  if (raw === null || state === null) return undefined;
  let stored: unknown;
  try {
    stored = JSON.parse(raw);
  } catch {
    return undefined;
  }
  const parsed = pendingSchema.safeParse(stored);
  return parsed.success && parsed.data.state === state && parsed.data.slug === slug
    ? parsed.data
    : undefined;
}
