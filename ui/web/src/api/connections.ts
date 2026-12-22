import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useWorkspace } from "../workspace";
import { send, sendJson, workspaceApiPath } from "./client";
import {
  zGetApiV1WorkspacesByWorkspaceSlugForgeConnectionsResponse,
  zPatchApiV1WorkspacesByWorkspaceSlugForgeConnectionsByConnectionIdResponse,
  zPostApiV1WorkspacesByWorkspaceSlugForgeConnectionsResponse,
} from "./generated/zod.gen";
import { allPages } from "./queries";
import type { CreateForgeConnectionRequest, UpdateForgeConnectionRequest } from "./types";

export function useForgeConnections(enabled = true) {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["forge-connections", slug],
    queryFn: ({ signal }) =>
      allPages(
        workspaceApiPath(slug, "forge-connections"),
        {},
        zGetApiV1WorkspacesByWorkspaceSlugForgeConnectionsResponse,
        signal,
      ),
    enabled,
  });
}

function useConnectionsChanged() {
  const { slug } = useWorkspace();
  const queryClient = useQueryClient();
  return () => queryClient.invalidateQueries({ queryKey: ["forge-connections", slug] });
}

export function useCreateForgeConnection() {
  const { slug } = useWorkspace();
  const changed = useConnectionsChanged();
  return useMutation({
    mutationFn: (request: CreateForgeConnectionRequest) =>
      sendJson(
        "POST",
        workspaceApiPath(slug, "forge-connections"),
        request,
        zPostApiV1WorkspacesByWorkspaceSlugForgeConnectionsResponse,
      ),
    onSuccess: changed,
  });
}

export function useUpdateForgeConnection(id: string) {
  const { slug } = useWorkspace();
  const changed = useConnectionsChanged();
  return useMutation({
    mutationFn: (request: UpdateForgeConnectionRequest) =>
      sendJson(
        "PATCH",
        workspaceApiPath(slug, "forge-connections", id),
        request,
        zPatchApiV1WorkspacesByWorkspaceSlugForgeConnectionsByConnectionIdResponse,
      ),
    onSuccess: changed,
  });
}

export function useDeleteForgeConnection() {
  const { slug } = useWorkspace();
  const changed = useConnectionsChanged();
  return useMutation({
    mutationFn: (id: string) => send("DELETE", workspaceApiPath(slug, "forge-connections", id)),
    onSuccess: changed,
  });
}
