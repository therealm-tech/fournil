import { keepPreviousData, useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useWorkspace } from "../workspace";
import { getJson, send, sendJson, withQuery, workspaceApiPath } from "./client";
import {
  zGetApiV1WorkspacesByWorkspaceSlugForgeConnectionsByConnectionIdRepositoriesResponse,
  zGetApiV1WorkspacesByWorkspaceSlugForgeConnectionsResponse,
  zPatchApiV1WorkspacesByWorkspaceSlugForgeConnectionsByConnectionIdResponse,
  zPostApiV1WorkspacesByWorkspaceSlugForgeConnectionsResponse,
} from "./generated/zod.gen";
import { allPages } from "./queries";
import type {
  CreateForgeConnectionRequest,
  ForgeConnectionResponse,
  UpdateForgeConnectionRequest,
} from "./types";
import { useRepositoriesChanged } from "./workspaces";

/** How often to look whether fournil listed what a new connection reaches. */
const LISTING_REFRESH = 3_000;

/** Whether fournil has yet to list what the connection reaches. */
export function isListing(connection: ForgeConnectionResponse): boolean {
  return !connection.listedAt && !connection.unusableReason;
}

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
    refetchInterval: ({ state }) => (state.data?.some(isListing) ? LISTING_REFRESH : false),
  });
}

/** How many repositories a search shows at once. */
export const REACHABLE_SHOWN = 50;

/** The first repositories `connection` reaches whose path holds `q`. */
export function useReachableRepositories(connection: ForgeConnectionResponse, q: string) {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["reachable-repositories", slug, connection.id, connection.listedAt, q],
    queryFn: ({ signal }) =>
      getJson(
        withQuery(workspaceApiPath(slug, "forge-connections", connection.id, "repositories"), {
          q,
          perPage: REACHABLE_SHOWN,
        }),
        zGetApiV1WorkspacesByWorkspaceSlugForgeConnectionsByConnectionIdRepositoriesResponse,
        signal,
      ),
    placeholderData: keepPreviousData,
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
  const detached = useRepositoriesChanged();
  return useMutation({
    mutationFn: (id: string) => send("DELETE", workspaceApiPath(slug, "forge-connections", id)),
    onSuccess: () => Promise.all([changed(), detached()]),
  });
}
