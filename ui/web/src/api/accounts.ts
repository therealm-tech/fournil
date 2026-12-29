import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { markLoggedOut, resetAuth } from "./auth";
import { apiPath, getJson, send, sendJson } from "./client";
import {
  zGetApiV1DefaultQuotasResponse,
  zGetApiV1InvitationsResponse,
  zGetApiV1QuotaExceptionsResponse,
  zGetApiV1TokensResponse,
  zGetApiV1UsersResponse,
  zPatchApiV1UsersByUserIdResponse,
  zPostApiV1InvitationsResponse,
  zPostApiV1TokensResponse,
  zPostApiV1UsersByUserIdPasswordResetsResponse,
  zPostApiV1UsersResponse,
  zPutApiV1QuotaExceptionsByUserIdResponse,
} from "./generated/zod.gen";
import { allPages } from "./queries";
import type {
  CreatePasswordChangeRequest,
  CreateSessionRequest,
  CreateTokenRequest,
  CreateUserRequest,
  ReplaceQuotaExceptionRequest,
  UpdateUserRequest,
} from "./types";

/** Forgets what the previous account read, and reads again as the new one. */
function useSignedIn() {
  const queryClient = useQueryClient();
  return async () => {
    resetAuth();
    await queryClient.resetQueries();
  };
}

export function useLogIn() {
  const signedIn = useSignedIn();
  return useMutation({
    mutationFn: (request: CreateSessionRequest) => send("POST", apiPath("session"), request),
    onSuccess: signedIn,
  });
}

export function useLogOut() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: () => send("DELETE", apiPath("session")),
    onSuccess: async () => {
      markLoggedOut();
      await queryClient.resetQueries();
    },
  });
}

/** Creates the account of an invitation, which signs this browser in. */
export function useCreateAccount() {
  const signedIn = useSignedIn();
  return useMutation({
    mutationFn: (request: CreateUserRequest) =>
      sendJson("POST", apiPath("users"), request, zPostApiV1UsersResponse),
    onSuccess: signedIn,
  });
}

/** Sets a new password, which signs this browser in again and every other one out. */
export function useChangePassword() {
  const signedIn = useSignedIn();
  return useMutation({
    mutationFn: (request: CreatePasswordChangeRequest) =>
      send("POST", apiPath("password-changes"), request),
    onSuccess: signedIn,
  });
}

export function useUnlinkIdentity() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (identityId: string) => send("DELETE", apiPath("identities", identityId)),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["session"] }),
  });
}

export function useTokens() {
  return useQuery({
    queryKey: ["tokens"],
    queryFn: ({ signal }) => allPages(apiPath("tokens"), {}, zGetApiV1TokensResponse, signal),
  });
}

/** Creates an API token: its answer is the only one to show it. */
export function useCreateToken() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (request: CreateTokenRequest) =>
      sendJson("POST", apiPath("tokens"), request, zPostApiV1TokensResponse),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["tokens"] }),
  });
}

export function useRevokeToken() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (tokenId: string) => send("DELETE", apiPath("tokens", tokenId)),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["tokens"] }),
  });
}

export function useUsers() {
  return useQuery({
    queryKey: ["users"],
    queryFn: ({ signal }) => allPages(apiPath("users"), {}, zGetApiV1UsersResponse, signal),
  });
}

export function useUpdateUser() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: ({ userId, change }: { userId: string; change: UpdateUserRequest }) =>
      sendJson("PATCH", apiPath("users", userId), change, zPatchApiV1UsersByUserIdResponse),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["users"] }),
  });
}

/** A reset link for the account: its answer is the only one to show it. */
export function useCreateReset() {
  return useMutation({
    mutationFn: (userId: string) =>
      sendJson(
        "POST",
        apiPath("users", userId, "password-resets"),
        undefined,
        zPostApiV1UsersByUserIdPasswordResetsResponse,
      ),
  });
}

export function useDefaultQuotas() {
  return useQuery({
    queryKey: ["default-quotas"],
    queryFn: ({ signal }) =>
      getJson(apiPath("default-quotas"), zGetApiV1DefaultQuotasResponse, signal),
  });
}

export function useQuotaExceptions() {
  return useQuery({
    queryKey: ["quota-exceptions"],
    queryFn: ({ signal }) =>
      allPages(apiPath("quota-exceptions"), {}, zGetApiV1QuotaExceptionsResponse, signal),
  });
}

export function useSetQuotaException() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: ({ userId, request }: { userId: string; request: ReplaceQuotaExceptionRequest }) =>
      sendJson(
        "PUT",
        apiPath("quota-exceptions", userId),
        request,
        zPutApiV1QuotaExceptionsByUserIdResponse,
      ),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["quota-exceptions"] }),
  });
}

/** Puts the account back under the instance's quotas. */
export function useDeleteQuotaException() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (userId: string) => send("DELETE", apiPath("quota-exceptions", userId)),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["quota-exceptions"] }),
  });
}

export function useInvitations() {
  return useQuery({
    queryKey: ["invitations"],
    queryFn: ({ signal }) =>
      allPages(apiPath("invitations"), {}, zGetApiV1InvitationsResponse, signal),
  });
}

/** An invitation link: its answer is the only one to show it. */
export function useCreateInvitation() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: () =>
      sendJson("POST", apiPath("invitations"), undefined, zPostApiV1InvitationsResponse),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["invitations"] }),
  });
}

export function useDeleteInvitation() {
  const queryClient = useQueryClient();
  return useMutation({
    mutationFn: (invitationId: string) => send("DELETE", apiPath("invitations", invitationId)),
    onSuccess: () => queryClient.invalidateQueries({ queryKey: ["invitations"] }),
  });
}
