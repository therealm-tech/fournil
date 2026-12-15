import {
  keepPreviousData,
  useInfiniteQuery,
  useMutation,
  useQueries,
  useQuery,
} from "@tanstack/react-query";
import type { z } from "zod";
import { apiPath, getJson, postJson, type Query, withQuery } from "./client";
import {
  zGetApiV1CostsResponse,
  zGetApiV1EventsResponse,
  zGetApiV1MessagesResponse,
  zGetApiV1ProjectsByProjectNameMilestonesByMilestoneTitleResponse,
  zGetApiV1ProjectsByProjectNameMilestonesResponse,
  zGetApiV1ProjectsResponse,
  zGetApiV1ReleasesResponse,
  zGetApiV1RepositoriesByRepositoryIdResponse,
  zGetApiV1RepositoriesResponse,
  zGetApiV1RunsByRunIdResponse,
  zGetApiV1RunsByRunIdTranscriptResponse,
  zGetApiV1RunsResponse,
  zGetApiV1SessionResponse,
  zGetApiV1TicketsByTicketIdResponse,
  zGetApiV1TicketsResponse,
  zPostApiV1TokensResponse,
} from "./generated/zod.gen";
import type {
  CostsQuery,
  CreateTokenRequest,
  EventsQuery,
  MessagesQuery,
  Page,
  ReleasesQuery,
  RepositoryResponse,
  RunsQuery,
  TicketsQuery,
} from "./types";

/** The API's largest page. */
export const MAX_PAGE = 100;

/** The first key of every query a new event can change: they refetch as the log grows. */
export const LIVE_KEYS = [
  "projects",
  "repositories",
  "milestones",
  "milestone",
  "tickets",
  "ticket",
  "runs",
  "run",
  "messages",
  "events",
  "costs",
  "releases",
] as const;

function nextPage<Item>(last: Page<Item>): number | undefined {
  return last.page * last.perPage < last.total ? last.page + 1 : undefined;
}

/** Reads every page of a collection: only for collections a deployment keeps small. */
async function allPages<Schema extends z.ZodType<Page<unknown>>>(
  path: string,
  query: Query,
  schema: Schema,
  signal: AbortSignal,
): Promise<z.infer<Schema>["items"]> {
  const items: z.infer<Schema>["items"] = [];
  for (let page = 1; ; page += 1) {
    const result = await getJson(
      withQuery(path, { ...query, page, perPage: MAX_PAGE }),
      schema,
      signal,
    );
    items.push(...result.items);
    if (nextPage(result) === undefined) {
      return items;
    }
  }
}

export function useSession() {
  return useQuery({
    queryKey: ["session"],
    queryFn: ({ signal }) => getJson("/api/v1/session", zGetApiV1SessionResponse, signal),
    staleTime: 60_000,
  });
}

/** Creates an API token with the session's identities: its answer is the only one to show it. */
export function useCreateToken() {
  return useMutation({
    mutationFn: (request: CreateTokenRequest) =>
      postJson(apiPath("tokens"), request, zPostApiV1TokensResponse),
  });
}

export function useProjects() {
  return useQuery({
    queryKey: ["projects"],
    queryFn: ({ signal }) => allPages(apiPath("projects"), {}, zGetApiV1ProjectsResponse, signal),
  });
}

export function useRepositories(projectName: string | undefined) {
  return useQuery({
    queryKey: ["repositories", projectName],
    queryFn: ({ signal }) =>
      allPages(apiPath("repositories"), { projectName }, zGetApiV1RepositoriesResponse, signal),
    enabled: projectName !== undefined,
  });
}

/** Looks a repository up by id among the project's. */
export function useRepositoryIndex(
  projectName: string | undefined,
): (id: string) => RepositoryResponse | undefined {
  const { data } = useRepositories(projectName);
  return (id) => data?.find((repository) => repository.id === id);
}

export function useRepository(repositoryId: string | undefined) {
  return useQuery({
    queryKey: ["repositories", "one", repositoryId],
    queryFn: ({ signal }) =>
      getJson(
        apiPath("repositories", repositoryId ?? ""),
        zGetApiV1RepositoriesByRepositoryIdResponse,
        signal,
      ),
    enabled: repositoryId !== undefined,
    staleTime: 60_000,
  });
}

export function useMilestones(projectName: string | undefined, state?: "open" | "closed") {
  return useQuery({
    queryKey: ["milestones", projectName, state],
    queryFn: ({ signal }) =>
      getJson(
        withQuery(apiPath("projects", projectName ?? "", "milestones"), { state, perPage: 20 }),
        zGetApiV1ProjectsByProjectNameMilestonesResponse,
        signal,
      ),
    enabled: projectName !== undefined,
  });
}

export function useMilestone(projectName: string | undefined, title: string | undefined) {
  return useQuery({
    queryKey: ["milestone", projectName, title],
    queryFn: ({ signal }) =>
      getJson(
        apiPath("projects", projectName ?? "", "milestones", title ?? ""),
        zGetApiV1ProjectsByProjectNameMilestonesByMilestoneTitleResponse,
        signal,
      ),
    enabled: projectName !== undefined && title !== undefined,
  });
}

export function useTicketPages(query: TicketsQuery, perPage: number, enabled = true) {
  return useInfiniteQuery({
    queryKey: ["tickets", query, perPage],
    queryFn: ({ pageParam, signal }) =>
      getJson(
        withQuery(apiPath("tickets"), { ...query, page: pageParam, perPage }),
        zGetApiV1TicketsResponse,
        signal,
      ),
    initialPageParam: 1,
    getNextPageParam: nextPage,
    placeholderData: keepPreviousData,
    enabled,
  });
}

/** Every ticket of the query: only for one a milestone or a state keeps small. */
export function useAllTickets(query: TicketsQuery, enabled = true) {
  return useQuery({
    queryKey: ["tickets", query, "all"],
    queryFn: ({ signal }) => allPages(apiPath("tickets"), query, zGetApiV1TicketsResponse, signal),
    enabled,
  });
}

/** How many tickets the query finds, from a one-ticket page. */
export function useTicketCount(query: TicketsQuery, enabled = true) {
  return useQuery({
    queryKey: ["tickets", query, "count"],
    queryFn: ({ signal }) =>
      getJson(
        withQuery(apiPath("tickets"), { ...query, perPage: 1 }),
        zGetApiV1TicketsResponse,
        signal,
      ),
    select: (page) => page.total,
    enabled,
  });
}

/** How many runs the query finds, from a one-run page. */
export function useRunCount(query: RunsQuery, enabled = true) {
  return useQuery({
    queryKey: ["runs", query, "count"],
    queryFn: ({ signal }) =>
      getJson(withQuery(apiPath("runs"), { ...query, perPage: 1 }), zGetApiV1RunsResponse, signal),
    select: (page) => page.total,
    enabled,
  });
}

function ticketQuery(ticketId: string | undefined) {
  return {
    queryKey: ["ticket", ticketId],
    queryFn: ({ signal }: { signal: AbortSignal }) =>
      getJson(apiPath("tickets", ticketId ?? ""), zGetApiV1TicketsByTicketIdResponse, signal),
    enabled: ticketId !== undefined,
    staleTime: 30_000,
  };
}

export function useTicket(ticketId: string | undefined) {
  return useQuery(ticketQuery(ticketId));
}

/** Several tickets by id, each one cached as `useTicket` caches it. */
export function useTicketIndex(ticketIds: readonly string[]) {
  return useQueries({
    queries: ticketIds.map((id) => ticketQuery(id)),
    combine: (results) => {
      const byId = new Map(
        results.flatMap((result) => (result.data ? [[result.data.id, result.data] as const] : [])),
      );
      return (id: string | null | undefined) => (id ? byId.get(id) : undefined);
    },
  });
}

export function useRuns(query: RunsQuery, perPage = MAX_PAGE, enabled = true) {
  return useQuery({
    queryKey: ["runs", query, perPage],
    queryFn: ({ signal }) =>
      getJson(withQuery(apiPath("runs"), { ...query, perPage }), zGetApiV1RunsResponse, signal),
    enabled,
  });
}

export function useAllRuns(query: RunsQuery, enabled = true) {
  return useQuery({
    queryKey: ["runs", query, "all"],
    queryFn: ({ signal }) => allPages(apiPath("runs"), query, zGetApiV1RunsResponse, signal),
    enabled,
  });
}

export function useRun(runId: string | undefined) {
  return useQuery({
    queryKey: ["run", runId],
    queryFn: ({ signal }) =>
      getJson(apiPath("runs", runId ?? ""), zGetApiV1RunsByRunIdResponse, signal),
    enabled: runId !== undefined,
  });
}

/** The whole transcript: its page after page, oldest first. */
export function useTranscript(runId: string | undefined) {
  return useQuery({
    queryKey: ["transcript", runId],
    queryFn: ({ signal }) =>
      allPages(
        apiPath("runs", runId ?? "", "transcript"),
        {},
        zGetApiV1RunsByRunIdTranscriptResponse,
        signal,
      ),
    enabled: runId !== undefined,
  });
}

export function useMessagePages(query: MessagesQuery, perPage = 50) {
  return useInfiniteQuery({
    queryKey: ["messages", query, perPage],
    queryFn: ({ pageParam, signal }) =>
      getJson(
        withQuery(apiPath("messages"), { ...query, page: pageParam, perPage }),
        zGetApiV1MessagesResponse,
        signal,
      ),
    initialPageParam: 1,
    getNextPageParam: nextPage,
    placeholderData: keepPreviousData,
  });
}

export function useMessageCount(query: MessagesQuery, enabled = true) {
  return useQuery({
    queryKey: ["messages", query, "count"],
    queryFn: ({ signal }) =>
      getJson(
        withQuery(apiPath("messages"), { ...query, perPage: 1 }),
        zGetApiV1MessagesResponse,
        signal,
      ),
    select: (page) => page.total,
    enabled,
  });
}

interface EventsPage {
  page: number;
  untilId?: string;
}

/**
 * The events, newest first. Later pages count from the first page's newest event, so that they
 * stay put while the log grows.
 */
export function useEventPages(query: EventsQuery, perPage = 50) {
  return useInfiniteQuery({
    queryKey: ["events", query, perPage],
    queryFn: async ({ pageParam, signal }) =>
      getJson(
        withQuery(apiPath("events"), {
          ...query,
          page: pageParam.page,
          perPage,
          untilId: pageParam.untilId,
        }),
        zGetApiV1EventsResponse,
        signal,
      ),
    initialPageParam: { page: 1 } as EventsPage,
    getNextPageParam: (last, pages) => {
      const page = nextPage(last);
      const untilId = pages[0]?.items[0]?.id;
      return page === undefined
        ? undefined
        : ({ page, ...(untilId ? { untilId } : {}) } as EventsPage);
    },
    placeholderData: keepPreviousData,
  });
}

export function useCosts(query: CostsQuery, enabled = true) {
  return useQuery({
    queryKey: ["costs", query],
    queryFn: ({ signal }) =>
      getJson(
        withQuery(apiPath("costs"), { ...query, perPage: MAX_PAGE }),
        zGetApiV1CostsResponse,
        signal,
      ),
    enabled,
  });
}

/**
 * Every release of the query. A person may edit a release note on the forge, which no event
 * announces: they are read again every minute.
 */
export function useReleases(query: ReleasesQuery, enabled = true) {
  return useQuery({
    queryKey: ["releases", query],
    queryFn: ({ signal }) =>
      allPages(apiPath("releases"), query, zGetApiV1ReleasesResponse, signal),
    enabled,
    refetchInterval: 60_000,
  });
}
