import type { WorkspaceRole } from "./api/types";

/** From the most to the least power. */
export const ROLES: readonly WorkspaceRole[] = ["owner", "admin", "member", "viewer"];

/** Whether the role opens the workspace's settings pages: members, repositories, settings. */
export function managesWorkspace(role: WorkspaceRole): boolean {
  return role === "owner" || role === "admin";
}

/** Whether the role reads transcripts and broker messages. */
export function readsTranscripts(role: WorkspaceRole): boolean {
  return role !== "viewer";
}

/** Whether `caller` may change the role of a member who has `target`, or remove them. */
export function managesMember(caller: WorkspaceRole, target: WorkspaceRole): boolean {
  if (caller === "owner") return true;
  return caller === "admin" && (target === "member" || target === "viewer");
}

/** The roles `caller` may give, to a member or through an invitation. */
export function grantableRoles(caller: WorkspaceRole): WorkspaceRole[] {
  return ROLES.filter((role) => managesMember(caller, role));
}
