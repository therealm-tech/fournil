import { useMutation, useQueries, useQuery, useQueryClient } from "@tanstack/react-query";
import { useWorkspace } from "../workspace";
import { getJson, send, sendJson, workspaceApiPath } from "./client";
import {
  zGetApiV1WorkspacesByWorkspaceSlugBudgetsResponse,
  zGetApiV1WorkspacesByWorkspaceSlugDefaultsResponse,
  zGetApiV1WorkspacesByWorkspaceSlugModelProvidersByProviderIdModelsResponse,
  zGetApiV1WorkspacesByWorkspaceSlugModelProvidersResponse,
  zGetApiV1WorkspacesByWorkspaceSlugProfilesResponse,
  zPatchApiV1WorkspacesByWorkspaceSlugModelProvidersByProviderIdResponse,
  zPostApiV1WorkspacesByWorkspaceSlugBudgetsResponse,
  zPostApiV1WorkspacesByWorkspaceSlugModelProvidersResponse,
  zPostApiV1WorkspacesByWorkspaceSlugProfilesResponse,
  zPutApiV1WorkspacesByWorkspaceSlugBudgetsByBudgetIdResponse,
  zPutApiV1WorkspacesByWorkspaceSlugDefaultsResponse,
  zPutApiV1WorkspacesByWorkspaceSlugProfilesByProfileNameResponse,
} from "./generated/zod.gen";
import { allPages } from "./queries";
import type {
  CreateBudgetRequest,
  CreateModelProviderRequest,
  CreateProfileRequest,
  ModelProviderResponse,
  ModelResponse,
  UpdateBudgetRequest,
  UpdateDefaultsRequest,
  UpdateModelProviderRequest,
  UpdateProfileRequest,
} from "./types";

export function useModelProviders(enabled = true) {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["model-providers", slug],
    queryFn: ({ signal }) =>
      allPages(
        workspaceApiPath(slug, "model-providers"),
        {},
        zGetApiV1WorkspacesByWorkspaceSlugModelProvidersResponse,
        signal,
      ),
    enabled,
  });
}

/** Each provider's models, in the order of `providers`; `undefined` until it is read. */
export function useProviderModels(
  providers: readonly ModelProviderResponse[],
): (ModelResponse[] | undefined)[] {
  const { slug } = useWorkspace();
  return useQueries({
    queries: providers.map((provider) => ({
      queryKey: ["model-providers", slug, provider.id, "models"],
      queryFn: ({ signal }: { signal: AbortSignal }) =>
        allPages(
          workspaceApiPath(slug, "model-providers", provider.id, "models"),
          {},
          zGetApiV1WorkspacesByWorkspaceSlugModelProvidersByProviderIdModelsResponse,
          signal,
        ),
    })),
  }).map((query) => query.data);
}

/** A change to providers changes what the defaults and profiles show of them. */
function useModelsChanged() {
  const { slug } = useWorkspace();
  const queryClient = useQueryClient();
  return () =>
    Promise.all(
      ["model-providers", "defaults", "profiles", "budgets"].map((key) =>
        queryClient.invalidateQueries({ queryKey: [key, slug] }),
      ),
    );
}

export function useCreateModelProvider() {
  const { slug } = useWorkspace();
  const changed = useModelsChanged();
  return useMutation({
    mutationFn: (request: CreateModelProviderRequest) =>
      sendJson(
        "POST",
        workspaceApiPath(slug, "model-providers"),
        request,
        zPostApiV1WorkspacesByWorkspaceSlugModelProvidersResponse,
      ),
    onSuccess: changed,
  });
}

export function useUpdateModelProvider(id: string) {
  const { slug } = useWorkspace();
  const changed = useModelsChanged();
  return useMutation({
    mutationFn: (request: UpdateModelProviderRequest) =>
      sendJson(
        "PATCH",
        workspaceApiPath(slug, "model-providers", id),
        request,
        zPatchApiV1WorkspacesByWorkspaceSlugModelProvidersByProviderIdResponse,
      ),
    onSuccess: changed,
  });
}

export function useDeleteModelProvider() {
  const { slug } = useWorkspace();
  const changed = useModelsChanged();
  return useMutation({
    mutationFn: (id: string) => send("DELETE", workspaceApiPath(slug, "model-providers", id)),
    onSuccess: changed,
  });
}

export function useDefaults() {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["defaults", slug],
    queryFn: ({ signal }) =>
      getJson(
        workspaceApiPath(slug, "defaults"),
        zGetApiV1WorkspacesByWorkspaceSlugDefaultsResponse,
        signal,
      ),
  });
}

export function useSaveDefaults() {
  const { slug } = useWorkspace();
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (request: UpdateDefaultsRequest) =>
      sendJson(
        "PUT",
        workspaceApiPath(slug, "defaults"),
        request,
        zPutApiV1WorkspacesByWorkspaceSlugDefaultsResponse,
      ),
    onSuccess: async (defaults) => {
      queryClient.setQueryData(["defaults", slug], defaults);
      await queryClient.invalidateQueries({ queryKey: ["budgets", slug] });
    },
  });
}

export function useProfiles() {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["profiles", slug],
    queryFn: ({ signal }) =>
      allPages(
        workspaceApiPath(slug, "profiles"),
        {},
        zGetApiV1WorkspacesByWorkspaceSlugProfilesResponse,
        signal,
      ),
  });
}

/** What a change to profiles or to budgets changes: each shows the other. */
function useProfilesChanged() {
  const { slug } = useWorkspace();
  const queryClient = useQueryClient();
  return () =>
    Promise.all(
      ["defaults", "profiles", "budgets", "costs", "tickets"].map((key) =>
        queryClient.invalidateQueries({ queryKey: [key, slug] }),
      ),
    );
}

export function useCreateProfile() {
  const { slug } = useWorkspace();
  const changed = useProfilesChanged();
  return useMutation({
    mutationFn: (request: CreateProfileRequest) =>
      sendJson(
        "POST",
        workspaceApiPath(slug, "profiles"),
        request,
        zPostApiV1WorkspacesByWorkspaceSlugProfilesResponse,
      ),
    onSuccess: changed,
  });
}

export function useUpdateProfile(name: string) {
  const { slug } = useWorkspace();
  const changed = useProfilesChanged();
  return useMutation({
    mutationFn: (request: UpdateProfileRequest) =>
      sendJson(
        "PUT",
        workspaceApiPath(slug, "profiles", name),
        request,
        zPutApiV1WorkspacesByWorkspaceSlugProfilesByProfileNameResponse,
      ),
    onSuccess: changed,
  });
}

export function useDeleteProfile() {
  const { slug } = useWorkspace();
  const changed = useProfilesChanged();
  return useMutation({
    mutationFn: (name: string) => send("DELETE", workspaceApiPath(slug, "profiles", name)),
    onSuccess: changed,
  });
}

/** The workspace's budgets, which every member and viewer reads. */
export function useBudgets() {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["budgets", slug],
    queryFn: ({ signal }) =>
      allPages(
        workspaceApiPath(slug, "budgets"),
        {},
        zGetApiV1WorkspacesByWorkspaceSlugBudgetsResponse,
        signal,
      ),
  });
}

export function useCreateBudget() {
  const { slug } = useWorkspace();
  const changed = useProfilesChanged();
  return useMutation({
    mutationFn: (request: CreateBudgetRequest) =>
      sendJson(
        "POST",
        workspaceApiPath(slug, "budgets"),
        request,
        zPostApiV1WorkspacesByWorkspaceSlugBudgetsResponse,
      ),
    onSuccess: changed,
  });
}

export function useUpdateBudget() {
  const { slug } = useWorkspace();
  const changed = useProfilesChanged();
  return useMutation({
    mutationFn: ({ id, request }: { id: string; request: UpdateBudgetRequest }) =>
      sendJson(
        "PUT",
        workspaceApiPath(slug, "budgets", id),
        request,
        zPutApiV1WorkspacesByWorkspaceSlugBudgetsByBudgetIdResponse,
      ),
    onSuccess: changed,
  });
}

export function useDeleteBudget() {
  const { slug } = useWorkspace();
  const changed = useProfilesChanged();
  return useMutation({
    mutationFn: (id: string) => send("DELETE", workspaceApiPath(slug, "budgets", id)),
    onSuccess: changed,
  });
}
