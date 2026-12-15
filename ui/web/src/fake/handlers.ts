import { HttpResponse, http } from "msw";
import type {
  CostGroupResponse,
  EventResponse,
  MessageResponse,
  MilestoneResponse,
  Page,
  ProblemResponse,
  ProjectResponse,
  ReleaseResponse,
  RepositoryResponse,
  RunResponse,
  RunSummaryResponse,
  SessionResponse,
  TicketResponse,
  TicketSummaryResponse,
  TokenResponse,
  TranscriptEntryResponse,
} from "../api/types";
import type { FakeData } from "./data";

/** One page of `items`, as the API cuts it from `page` and `perPage`. */
function paginate<Item>(items: Item[], url: URL) {
  const page = Number(url.searchParams.get("page") ?? 1);
  const perPage = Number(url.searchParams.get("perPage") ?? 50);
  return {
    items: items.slice((page - 1) * perPage, page * perPage),
    page,
    perPage,
    total: items.length,
  };
}

function notFound(what: string): Response {
  const problem: ProblemResponse = { type: "not-found", title: `${what} not found`, status: 404 };
  return Response.json(problem, {
    status: 404,
    headers: { "Content-Type": "application/problem+json" },
  });
}

/** A filter on a comma-separated query parameter: no parameter keeps everything. */
function oneOf(url: URL, name: string): (value: string | null | undefined) => boolean {
  const wanted = url.searchParams.get(name)?.split(",").filter(Boolean);
  return (value) =>
    !wanted ||
    wanted.length === 0 ||
    (value !== null && value !== undefined && wanted.includes(value));
}

function flag(url: URL, name: string): boolean | undefined {
  const value = url.searchParams.get(name);
  return value === null ? undefined : value === "true";
}

function costOf(runs: RunResponse[]): CostGroupResponse["cost"] {
  return {
    usd: runs.reduce((sum, run) => sum + run.cost.usd, 0),
    complete: runs.every((run) => run.cost.complete),
  };
}

/** The API's handlers, serving `data` with the filters the contract declares. */
export function createHandlers(data: FakeData) {
  const ticket = (id: string) => data.tickets.find((t) => t.id === id);
  const repositoryIds = (projectName: string | null) =>
    data.repositories
      .filter((r) => projectName === null || r.projectName === projectName)
      .map((r) => r.id);

  return [
    http.get("/api/v1/session", () => HttpResponse.json<SessionResponse>(data.session)),

    http.get("/api/v1/projects", ({ request }) =>
      HttpResponse.json<Page<ProjectResponse>>(paginate(data.projects, new URL(request.url))),
    ),

    http.get("/api/v1/projects/:projectName", ({ params }) => {
      const project = data.projects.find((p) => p.name === params.projectName);
      return project ? HttpResponse.json<ProjectResponse>(project) : notFound("project");
    }),

    http.get("/api/v1/projects/:projectName/milestones", ({ params, request }) => {
      const url = new URL(request.url);
      const state = url.searchParams.get("state");
      const milestones = data.milestones.filter(
        (m) => m.projectName === params.projectName && (state === null || m.state === state),
      );
      return HttpResponse.json<Page<MilestoneResponse>>(paginate(milestones, url));
    }),

    http.get("/api/v1/projects/:projectName/milestones/:milestoneTitle", ({ params }) => {
      const milestone = data.milestones.find(
        (m) => m.projectName === params.projectName && m.title === params.milestoneTitle,
      );
      return milestone ? HttpResponse.json<MilestoneResponse>(milestone) : notFound("milestone");
    }),

    http.get("/api/v1/repositories", ({ request }) => {
      const url = new URL(request.url);
      const project = url.searchParams.get("projectName");
      const q = url.searchParams.get("q")?.toLowerCase();
      const repositories = data.repositories.filter(
        (r) =>
          (project === null || r.projectName === project) &&
          (!q || r.path.toLowerCase().includes(q)),
      );
      return HttpResponse.json<Page<RepositoryResponse>>(paginate(repositories, url));
    }),

    http.get("/api/v1/repositories/:repositoryId", ({ params }) => {
      const repository = data.repositories.find((r) => r.id === params.repositoryId);
      return repository
        ? HttpResponse.json<RepositoryResponse>(repository)
        : notFound("repository");
    }),

    http.get("/api/v1/tickets", ({ request }) => {
      const url = new URL(request.url);
      const inProject = repositoryIds(url.searchParams.get("projectName"));
      const milestone = url.searchParams.get("milestoneTitle");
      const attention = flag(url, "attention");
      const states = oneOf(url, "state");
      const repositories = oneOf(url, "repositoryId");
      const tickets = data.tickets.filter(
        (t) =>
          inProject.includes(t.repositoryId) &&
          repositories(t.repositoryId) &&
          states(t.state) &&
          (milestone === null || t.milestoneTitle === milestone) &&
          (attention === undefined ||
            (t.attention !== null && t.attention !== undefined) === attention),
      );
      return HttpResponse.json<Page<TicketSummaryResponse>>(paginate(tickets, url));
    }),

    http.get("/api/v1/tickets/:ticketId", ({ params }) => {
      const found = ticket(String(params.ticketId));
      return found ? HttpResponse.json<TicketResponse>(found) : notFound("ticket");
    }),

    http.get("/api/v1/runs", ({ request }) => {
      const url = new URL(request.url);
      const inProject = repositoryIds(url.searchParams.get("projectName"));
      const repositories = oneOf(url, "repositoryId");
      const ticketId = url.searchParams.get("ticketId");
      const milestone = url.searchParams.get("milestoneTitle");
      const active = flag(url, "active");
      const since = url.searchParams.get("since");
      const runs = data.runs.filter(
        (r) =>
          inProject.includes(r.repositoryId) &&
          repositories(r.repositoryId) &&
          (ticketId === null || r.ticketId === ticketId) &&
          (milestone === null ||
            (r.ticketId && ticket(r.ticketId)?.milestoneTitle === milestone)) &&
          (active === undefined || (r.end === null || r.end === undefined) === active) &&
          (since === null || r.startedAt >= since),
      );
      return HttpResponse.json<Page<RunSummaryResponse>>(paginate(runs, url));
    }),

    http.get("/api/v1/runs/:runId", ({ params }) => {
      const run = data.runs.find((r) => r.id === params.runId);
      return run ? HttpResponse.json<RunResponse>(run) : notFound("run");
    }),

    http.get("/api/v1/runs/:runId/transcript", ({ params, request }) => {
      const entries = data.transcripts[String(params.runId)];
      return entries
        ? HttpResponse.json<Page<TranscriptEntryResponse>>(paginate(entries, new URL(request.url)))
        : notFound("run");
    }),

    http.get("/api/v1/messages", ({ request }) => {
      const url = new URL(request.url);
      const project = url.searchParams.get("projectName");
      const repositories = oneOf(url, "repositoryId");
      const ticketId = url.searchParams.get("ticketId");
      const runId = url.searchParams.get("runId");
      const milestone = url.searchParams.get("milestoneTitle");
      const direction = url.searchParams.get("direction") ?? "all";
      const q = url.searchParams.get("q")?.toLowerCase();
      const side = (s: { repositoryId: string; ticketId: string; runId: string }) =>
        repositories(s.repositoryId) &&
        (ticketId === null || s.ticketId === ticketId) &&
        (runId === null || s.runId === runId);
      const messages = data.messages.filter(
        (m) =>
          (project === null || m.projectName === project) &&
          (milestone === null || m.milestoneTitle === milestone) &&
          (!q || m.text.toLowerCase().includes(q)) &&
          ((direction !== "received" && side(m)) || (direction !== "sent" && m.reads.some(side))),
      );
      return HttpResponse.json<Page<MessageResponse>>(paginate(messages, url));
    }),

    http.get("/api/v1/events", ({ request }) => {
      const url = new URL(request.url);
      const types = oneOf(url, "type");
      const repositories = oneOf(url, "repositoryId");
      const ticketId = url.searchParams.get("ticketId");
      const runId = url.searchParams.get("runId");
      const attention = flag(url, "needsAttention");
      const events = data.events.filter(
        (e) =>
          types(e.type) &&
          (url.searchParams.get("repositoryId") === null || repositories(e.repositoryId)) &&
          (ticketId === null || e.ticketId === ticketId) &&
          (runId === null || e.runId === runId) &&
          (attention === undefined || e.needsAttention === attention),
      );
      return HttpResponse.json<Page<EventResponse>>(paginate(events, url));
    }),

    http.get("/api/v1/costs", ({ request }) => {
      const url = new URL(request.url);
      const since = url.searchParams.get("since");
      const runs = data.runs.filter((r) => since === null || r.startedAt >= since);
      const keyOf = (run: RunResponse) =>
        url.searchParams.get("groupBy") === "repository"
          ? run.repositoryId
          : new Date().toISOString().slice(0, 10);
      const groups = new Map<string, RunResponse[]>();
      for (const run of runs) groups.set(keyOf(run), [...(groups.get(keyOf(run)) ?? []), run]);
      const items: CostGroupResponse[] = [...groups].map(([key, group]) => ({
        key,
        cost: costOf(group),
        runs: group.length,
      }));
      return HttpResponse.json<Page<CostGroupResponse>>(paginate(items, url));
    }),

    http.get("/api/v1/releases", ({ request }) => {
      const url = new URL(request.url);
      const inProject = repositoryIds(url.searchParams.get("projectName"));
      const repositories = oneOf(url, "repositoryId");
      const states = oneOf(url, "state");
      const version = url.searchParams.get("version");
      const releases = data.releases.filter(
        (r) =>
          inProject.includes(r.repositoryId) &&
          repositories(r.repositoryId) &&
          states(r.state) &&
          (version === null || r.version === version),
      );
      return HttpResponse.json<Page<ReleaseResponse>>(paginate(releases, url));
    }),

    http.delete("/api/v1/session", () => new HttpResponse(null, { status: 204 })),

    http.post("/api/v1/tokens", async ({ request }) => {
      const body = (await request.json()) as { expiresInDays?: number };
      const days = body.expiresInDays ?? 30;
      return HttpResponse.json<TokenResponse>(
        {
          token: "fournil_eyJ2IjoxfQ.c2lnbmF0dXJl",
          id: "0193c4e2-7b5a-7c3e-9f1d-2a4b6c8d0e1f",
          expiresAt: new Date(Date.now() + days * 24 * 3_600_000).toISOString(),
          identities: data.session.identities.map((identity) => ({
            forgeId: identity.forgeId,
            accountId: identity.accountId,
            login: identity.login ?? "",
          })),
        },
        { status: 201 },
      );
    }),
  ];
}
