import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useWorkspace } from "../workspace";
import { apiPath, getJson, send, sendJson, workspaceApiPath } from "./client";
import {
  zGetApiV1WorkspacesByWorkspaceSlugInvitationsResponse,
  zGetApiV1WorkspacesByWorkspaceSlugMembersResponse,
  zGetApiV1WorkspacesByWorkspaceSlugReachableRepositoriesResponse,
  zGetApiV1WorkspacesByWorkspaceSlugResponse,
  zGetApiV1WorkspacesResponse,
  zPostApiV1MembershipPreviewsResponse,
  zPostApiV1MembershipsResponse,
  zPostApiV1WorkspacesByWorkspaceSlugInvitationsResponse,
  zPostApiV1WorkspacesResponse,
  zPutApiV1WorkspacesByWorkspaceSlugResponse,
} from "./generated/zod.gen";
import { allPages } from "./queries";
import type {
  CreateMemberInvitationRequest,
  CreateWorkspaceRequest,
  UpdateWorkspaceRequest,
  WorkspaceResponse,
  WorkspaceRole,
} from "./types";

/** The caller's workspaces, with their role in each. */
export function useWorkspaces() {
  return useQuery({
    queryKey: ["workspaces"],
    queryFn: ({ signal }) => getJson(apiPath("workspaces"), zGetApiV1WorkspacesResponse, signal),
  });
}

/**
 * The workspace a slug names. An earlier slug of a renamed workspace answers with the
 * workspace under its current one.
 */
export function useWorkspaceBySlug(slug: string) {
  return useQuery({
    queryKey: ["workspace", slug],
    queryFn: ({ signal }) =>
      getJson(apiPath("workspaces", slug), zGetApiV1WorkspacesByWorkspaceSlugResponse, signal),
    staleTime: 60_000,
  });
}

function useWorkspaceSaved() {
  const queryClient = useQueryClient();
  return async (workspace: WorkspaceResponse) => {
    queryClient.setQueryData(["workspace", workspace.slug], workspace);
    await queryClient.invalidateQueries({ queryKey: ["workspaces"] });
  };
}

export function useCreateWorkspace() {
  const saved = useWorkspaceSaved();
  return useMutation({
    mutationFn: (request: CreateWorkspaceRequest) =>
      sendJson("POST", apiPath("workspaces"), request, zPostApiV1WorkspacesResponse),
    onSuccess: saved,
  });
}

export function useUpdateWorkspace() {
  const { slug } = useWorkspace();
  const saved = useWorkspaceSaved();
  return useMutation({
    mutationFn: (request: UpdateWorkspaceRequest) =>
      sendJson(
        "PUT",
        apiPath("workspaces", slug),
        request,
        zPutApiV1WorkspacesByWorkspaceSlugResponse,
      ),
    onSuccess: saved,
  });
}

/** Deletes the workspace, or leaves it: either way, the caller is no longer in it. */
function useGone<Variables>(mutationFn: (variables: Variables) => Promise<void>) {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn,
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["workspaces"] }),
  });
}

export function useDeleteWorkspace() {
  const { slug } = useWorkspace();
  return useGone(() => send("DELETE", apiPath("workspaces", slug)));
}

/**
 * The workspace and the role of a member invitation, by the secret of its link: what a person
 * sees before joining. The secret goes in a body, never in a URL.
 */
export function useMembershipPreview(invitation: string) {
  return useQuery({
    queryKey: ["membership-preview", invitation],
    queryFn: () =>
      sendJson(
        "POST",
        apiPath("membership-previews"),
        { invitation },
        zPostApiV1MembershipPreviewsResponse,
      ),
    enabled: invitation !== "",
    retry: false,
    staleTime: Number.POSITIVE_INFINITY,
    gcTime: 0,
  });
}

/** Joins the workspace of a member invitation, by the secret of its link. */
export function useJoinWorkspace() {
  const saved = useWorkspaceSaved();
  return useMutation({
    mutationFn: (invitation: string) =>
      sendJson("POST", apiPath("memberships"), { invitation }, zPostApiV1MembershipsResponse),
    onSuccess: saved,
  });
}

export function useMembers() {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["members", slug],
    queryFn: ({ signal }) =>
      allPages(
        workspaceApiPath(slug, "members"),
        {},
        zGetApiV1WorkspacesByWorkspaceSlugMembersResponse,
        signal,
      ),
  });
}

export function useChangeRole() {
  const { slug } = useWorkspace();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: ({ userId, role }: { userId: string; role: WorkspaceRole }) =>
      send("PUT", workspaceApiPath(slug, "members", userId), { role }),
    onSettled: () => queryClient.invalidateQueries({ queryKey: ["members", slug] }),
  });
}

export function useRemoveMember() {
  const { slug } = useWorkspace();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (userId: string) => send("DELETE", workspaceApiPath(slug, "members", userId)),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["members", slug] }),
  });
}

/** Removes the caller from the workspace. */
export function useLeaveWorkspace() {
  const { slug } = useWorkspace();
  return useGone((userId: string) => send("DELETE", workspaceApiPath(slug, "members", userId)));
}

/** Takes the caller out of any of their workspaces, from outside it. */
export function useLeave() {
  return useGone(({ slug, userId }: { slug: string; userId: string }) =>
    send("DELETE", workspaceApiPath(slug, "members", userId)),
  );
}

export function useMemberInvitations() {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["member-invitations", slug],
    queryFn: ({ signal }) =>
      allPages(
        workspaceApiPath(slug, "invitations"),
        {},
        zGetApiV1WorkspacesByWorkspaceSlugInvitationsResponse,
        signal,
      ),
  });
}

/** A member invitation: its answer is the only one to show its link. */
export function useCreateMemberInvitation() {
  const { slug } = useWorkspace();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (request: CreateMemberInvitationRequest) =>
      sendJson(
        "POST",
        workspaceApiPath(slug, "invitations"),
        request,
        zPostApiV1WorkspacesByWorkspaceSlugInvitationsResponse,
      ),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["member-invitations", slug] }),
  });
}

export function useDeleteMemberInvitation() {
  const { slug } = useWorkspace();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (invitationId: string) =>
      send("DELETE", workspaceApiPath(slug, "invitations", invitationId)),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["member-invitations", slug] }),
  });
}

export function useReachableRepositories() {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["reachable-repositories", slug],
    queryFn: ({ signal }) =>
      allPages(
        workspaceApiPath(slug, "reachable-repositories"),
        {},
        zGetApiV1WorkspacesByWorkspaceSlugReachableRepositoriesResponse,
        signal,
      ),
  });
}

/** Attaches a repository to the workspace, or, with `attach` false, detaches it. */
export function useAttachRepository() {
  const { slug } = useWorkspace();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: ({ repositoryId, attach }: { repositoryId: string; attach: boolean }) =>
      send(attach ? "PUT" : "DELETE", workspaceApiPath(slug, "repositories", repositoryId)),
    onSettled: async () => {
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["reachable-repositories", slug] }),
        queryClient.invalidateQueries({ queryKey: ["repositories", slug] }),
        queryClient.invalidateQueries({ queryKey: ["projects", slug] }),
      ]);
    },
  });
}
