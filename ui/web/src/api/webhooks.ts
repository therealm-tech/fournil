import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { useWorkspace } from "../workspace";
import { send, sendJson, workspaceApiPath } from "./client";
import {
  zGetApiV1WorkspacesByWorkspaceSlugWebhooksResponse,
  zPatchApiV1WorkspacesByWorkspaceSlugWebhooksByWebhookIdResponse,
  zPostApiV1WorkspacesByWorkspaceSlugWebhooksResponse,
} from "./generated/zod.gen";
import { allPages } from "./queries";
import type { CreateWebhookRequest, UpdateWebhookRequest } from "./types";

export function useWebhooks() {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["webhooks", slug],
    queryFn: ({ signal }) =>
      allPages(
        workspaceApiPath(slug, "webhooks"),
        {},
        zGetApiV1WorkspacesByWorkspaceSlugWebhooksResponse,
        signal,
      ),
  });
}

function useWebhooksChanged() {
  const { slug } = useWorkspace();
  const queryClient = useQueryClient();
  return () => queryClient.invalidateQueries({ queryKey: ["webhooks", slug] });
}

export function useCreateWebhook() {
  const { slug } = useWorkspace();
  const changed = useWebhooksChanged();
  return useMutation({
    mutationFn: (request: CreateWebhookRequest) =>
      sendJson(
        "POST",
        workspaceApiPath(slug, "webhooks"),
        request,
        zPostApiV1WorkspacesByWorkspaceSlugWebhooksResponse,
      ),
    onSuccess: changed,
  });
}

export function useUpdateWebhook(id: string) {
  const { slug } = useWorkspace();
  const changed = useWebhooksChanged();
  return useMutation({
    mutationFn: (request: UpdateWebhookRequest) =>
      sendJson(
        "PATCH",
        workspaceApiPath(slug, "webhooks", id),
        request,
        zPatchApiV1WorkspacesByWorkspaceSlugWebhooksByWebhookIdResponse,
      ),
    onSuccess: changed,
  });
}

export function useDeleteWebhook() {
  const { slug } = useWorkspace();
  const changed = useWebhooksChanged();
  return useMutation({
    mutationFn: (id: string) => send("DELETE", workspaceApiPath(slug, "webhooks", id)),
    onSuccess: changed,
  });
}
