import { createContext, useCallback, useContext } from "react";
import { Link, type LinkProps } from "react-router";
import { z } from "zod";
import type { WorkspaceResponse } from "./api/types";

export const WorkspaceContext = createContext<WorkspaceResponse | undefined>(undefined);

/** The workspace a page under `/w/<slug>` shows, as its current slug names it. */
export function useWorkspace(): WorkspaceResponse {
  const workspace = useContext(WorkspaceContext);
  if (workspace === undefined) {
    throw new Error("useWorkspace needs a WorkspaceContext");
  }
  return workspace;
}

/** The workspace of the page, or none outside `/w/<slug>`. */
export function useOptionalWorkspace(): WorkspaceResponse | undefined {
  return useContext(WorkspaceContext);
}

export const NEW_WORKSPACE = "/workspaces/new";

export function workspaceHome(slug: string): string {
  return `/w/${encodeURIComponent(slug)}`;
}

/** A page of the workspace, from its path within it: `/runs` is `/w/<slug>/runs`. */
export function inWorkspace(slug: string, path: string): string {
  const home = workspaceHome(slug);
  return path === "/" || path.startsWith("/?") ? `${home}${path.slice(1)}` : `${home}${path}`;
}

export function useWorkspacePath(): (path: string) => string {
  const { slug } = useWorkspace();
  return useCallback((path: string) => inWorkspace(slug, path), [slug]);
}

/** A link to a page of the current workspace, `to` being its path within it. */
export function WorkspaceLink({ to, ...props }: Omit<LinkProps, "to"> & { to: string }) {
  const path = useWorkspacePath();
  return <Link to={path(to)} {...props} />;
}

const LAST_WORKSPACE = "fournil.workspace";

/** The slug of the workspace this browser opened last, which `/` opens again. */
export function lastWorkspace(): string | undefined {
  const parsed = z.string().min(1).safeParse(window.localStorage.getItem(LAST_WORKSPACE));
  return parsed.success ? parsed.data : undefined;
}

export function rememberWorkspace(slug: string): void {
  window.localStorage.setItem(LAST_WORKSPACE, slug);
}

export function forgetWorkspace(): void {
  window.localStorage.removeItem(LAST_WORKSPACE);
}
