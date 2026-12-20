import { keepPreviousData, useInfiniteQuery, useQueries, useQuery } from "@tanstack/react-query";
import type { z } from "zod";
import { useWorkspace } from "../workspace";
import { getJson, type Query, withQuery, workspaceApiPath } from "./client";
import {
  zGetApiV1SessionResponse,
  zGetApiV1WorkspacesByWorkspaceSlugCostsResponse,
  zGetApiV1WorkspacesByWorkspaceSlugEventsResponse,
  zGetApiV1WorkspacesByWorkspaceSlugMessagesResponse,
  zGetApiV1WorkspacesByWorkspaceSlugProjectsByProjectNameMilestonesByMilestoneTitleResponse,
  zGetApiV1WorkspacesByWorkspaceSlugProjectsByProjectNameMilestonesResponse,
  zGetApiV1WorkspacesByWorkspaceSlugProjectsResponse,
  zGetApiV1WorkspacesByWorkspaceSlugReleasesResponse,
  zGetApiV1WorkspacesByWorkspaceSlugRepositoriesByRepositoryIdResponse,
  zGetApiV1WorkspacesByWorkspaceSlugRepositoriesResponse,
  zGetApiV1WorkspacesByWorkspaceSlugRunsByRunIdResponse,
  zGetApiV1WorkspacesByWorkspaceSlugRunsByRunIdTranscriptResponse,
  zGetApiV1WorkspacesByWorkspaceSlugRunsResponse,
  zGetApiV1WorkspacesByWorkspaceSlugTicketsByTicketIdResponse,
  zGetApiV1WorkspacesByWorkspaceSlugTicketsResponse,
} from "./generated/zod.gen";
import type {
  CostsQuery,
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
export async function allPages<Schema extends z.ZodType<Page<unknown>>>(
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

export function useProjects() {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["projects", slug],
    queryFn: ({ signal }) =>
      allPages(
        workspaceApiPath(slug, "projects"),
        {},
        zGetApiV1WorkspacesByWorkspaceSlugProjectsResponse,
        signal,
      ),
  });
}

export function useRepositories(projectName: string | undefined) {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["repositories", slug, projectName],
    queryFn: ({ signal }) =>
      allPages(
        workspaceApiPath(slug, "repositories"),
        { projectName },
        zGetApiV1WorkspacesByWorkspaceSlugRepositoriesResponse,
        signal,
      ),
    enabled: projectName !== undefined,
  });
}

/** How many repositories the workspace holds, from a one-repository page. */
export function useRepositoryCount() {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["repositories", slug, "count"],
    queryFn: ({ signal }) =>
      getJson(
        withQuery(workspaceApiPath(slug, "repositories"), { perPage: 1 }),
        zGetApiV1WorkspacesByWorkspaceSlugRepositoriesResponse,
        signal,
      ),
    select: (page) => page.total,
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
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["repositories", slug, "one", repositoryId],
    queryFn: ({ signal }) =>
      getJson(
        workspaceApiPath(slug, "repositories", repositoryId ?? ""),
        zGetApiV1WorkspacesByWorkspaceSlugRepositoriesByRepositoryIdResponse,
        signal,
      ),
    enabled: repositoryId !== undefined,
    staleTime: 60_000,
  });
}

export function useMilestones(projectName: string | undefined, state?: "open" | "closed") {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["milestones", slug, projectName, state],
    queryFn: ({ signal }) =>
      getJson(
        withQuery(workspaceApiPath(slug, "projects", projectName ?? "", "milestones"), {
          state,
          perPage: 20,
        }),
        zGetApiV1WorkspacesByWorkspaceSlugProjectsByProjectNameMilestonesResponse,
        signal,
      ),
    enabled: projectName !== undefined,
  });
}

export function useMilestone(projectName: string | undefined, title: string | undefined) {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["milestone", slug, projectName, title],
    queryFn: ({ signal }) =>
      getJson(
        workspaceApiPath(slug, "projects", projectName ?? "", "milestones", title ?? ""),
        zGetApiV1WorkspacesByWorkspaceSlugProjectsByProjectNameMilestonesByMilestoneTitleResponse,
        signal,
      ),
    enabled: projectName !== undefined && title !== undefined,
  });
}

export function useTicketPages(query: TicketsQuery, perPage: number, enabled = true) {
  const { slug } = useWorkspace();
  return useInfiniteQuery({
    queryKey: ["tickets", slug, query, perPage],
    queryFn: ({ pageParam, signal }) =>
      getJson(
        withQuery(workspaceApiPath(slug, "tickets"), { ...query, page: pageParam, perPage }),
        zGetApiV1WorkspacesByWorkspaceSlugTicketsResponse,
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
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["tickets", slug, query, "all"],
    queryFn: ({ signal }) =>
      allPages(
        workspaceApiPath(slug, "tickets"),
        query,
        zGetApiV1WorkspacesByWorkspaceSlugTicketsResponse,
        signal,
      ),
    enabled,
  });
}

/** How many tickets the query finds, from a one-ticket page. */
export function useTicketCount(query: TicketsQuery, enabled = true) {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["tickets", slug, query, "count"],
    queryFn: ({ signal }) =>
      getJson(
        withQuery(workspaceApiPath(slug, "tickets"), { ...query, perPage: 1 }),
        zGetApiV1WorkspacesByWorkspaceSlugTicketsResponse,
        signal,
      ),
    select: (page) => page.total,
    enabled,
  });
}

/** How many runs the query finds, from a one-run page. */
export function useRunCount(query: RunsQuery, enabled = true) {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["runs", slug, query, "count"],
    queryFn: ({ signal }) =>
      getJson(
        withQuery(workspaceApiPath(slug, "runs"), { ...query, perPage: 1 }),
        zGetApiV1WorkspacesByWorkspaceSlugRunsResponse,
        signal,
      ),
    select: (page) => page.total,
    enabled,
  });
}

function ticketQuery(slug: string, ticketId: string | undefined) {
  return {
    queryKey: ["ticket", slug, ticketId],
    queryFn: ({ signal }: { signal: AbortSignal }) =>
      getJson(
        workspaceApiPath(slug, "tickets", ticketId ?? ""),
        zGetApiV1WorkspacesByWorkspaceSlugTicketsByTicketIdResponse,
        signal,
      ),
    enabled: ticketId !== undefined,
    staleTime: 30_000,
  };
}

export function useTicket(ticketId: string | undefined) {
  const { slug } = useWorkspace();
  return useQuery(ticketQuery(slug, ticketId));
}

/** Several tickets by id, each one cached as `useTicket` caches it. */
export function useTicketIndex(ticketIds: readonly string[]) {
  const { slug } = useWorkspace();
  return useQueries({
    queries: ticketIds.map((id) => ticketQuery(slug, id)),
    combine: (results) => {
      const byId = new Map(
        results.flatMap((result) => (result.data ? [[result.data.id, result.data] as const] : [])),
      );
      return (id: string | null | undefined) => (id ? byId.get(id) : undefined);
    },
  });
}

export function useRuns(query: RunsQuery, perPage = MAX_PAGE, enabled = true) {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["runs", slug, query, perPage],
    queryFn: ({ signal }) =>
      getJson(
        withQuery(workspaceApiPath(slug, "runs"), { ...query, perPage }),
        zGetApiV1WorkspacesByWorkspaceSlugRunsResponse,
        signal,
      ),
    enabled,
  });
}

export function useAllRuns(query: RunsQuery, enabled = true) {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["runs", slug, query, "all"],
    queryFn: ({ signal }) =>
      allPages(
        workspaceApiPath(slug, "runs"),
        query,
        zGetApiV1WorkspacesByWorkspaceSlugRunsResponse,
        signal,
      ),
    enabled,
  });
}

export function useRun(runId: string | undefined) {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["run", slug, runId],
    queryFn: ({ signal }) =>
      getJson(
        workspaceApiPath(slug, "runs", runId ?? ""),
        zGetApiV1WorkspacesByWorkspaceSlugRunsByRunIdResponse,
        signal,
      ),
    enabled: runId !== undefined,
  });
}

/** The whole transcript: its page after page, oldest first. */
export function useTranscript(runId: string | undefined) {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["transcript", slug, runId],
    queryFn: ({ signal }) =>
      allPages(
        workspaceApiPath(slug, "runs", runId ?? "", "transcript"),
        {},
        zGetApiV1WorkspacesByWorkspaceSlugRunsByRunIdTranscriptResponse,
        signal,
      ),
    enabled: runId !== undefined,
  });
}

export function useMessagePages(query: MessagesQuery, perPage = 50) {
  const { slug } = useWorkspace();
  return useInfiniteQuery({
    queryKey: ["messages", slug, query, perPage],
    queryFn: ({ pageParam, signal }) =>
      getJson(
        withQuery(workspaceApiPath(slug, "messages"), { ...query, page: pageParam, perPage }),
        zGetApiV1WorkspacesByWorkspaceSlugMessagesResponse,
        signal,
      ),
    initialPageParam: 1,
    getNextPageParam: nextPage,
    placeholderData: keepPreviousData,
  });
}

export function useMessageCount(query: MessagesQuery, enabled = true) {
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["messages", slug, query, "count"],
    queryFn: ({ signal }) =>
      getJson(
        withQuery(workspaceApiPath(slug, "messages"), { ...query, perPage: 1 }),
        zGetApiV1WorkspacesByWorkspaceSlugMessagesResponse,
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
  const { slug } = useWorkspace();
  return useInfiniteQuery({
    queryKey: ["events", slug, query, perPage],
    queryFn: async ({ pageParam, signal }) =>
      getJson(
        withQuery(workspaceApiPath(slug, "events"), {
          ...query,
          page: pageParam.page,
          perPage,
          untilId: pageParam.untilId,
        }),
        zGetApiV1WorkspacesByWorkspaceSlugEventsResponse,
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
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["costs", slug, query],
    queryFn: ({ signal }) =>
      getJson(
        withQuery(workspaceApiPath(slug, "costs"), { ...query, perPage: MAX_PAGE }),
        zGetApiV1WorkspacesByWorkspaceSlugCostsResponse,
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
  const { slug } = useWorkspace();
  return useQuery({
    queryKey: ["releases", slug, query],
    queryFn: ({ signal }) =>
      allPages(
        workspaceApiPath(slug, "releases"),
        query,
        zGetApiV1WorkspacesByWorkspaceSlugReleasesResponse,
        signal,
      ),
    enabled,
    refetchInterval: 60_000,
  });
}
