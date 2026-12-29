import { HttpResponse, http } from "msw";
import type {
  AttachRepositoriesRequest,
  BudgetResponse,
  CostGroupResponse,
  CreateBudgetRequest,
  CreatedTokenResponse,
  CreateForgeConnectionRequest,
  CreateModelProviderRequest,
  CreateProfileRequest,
  CreateProjectRequest,
  CreateTokenRequest,
  CreateWebhookRequest,
  DefaultQuotasResponse,
  DefaultsResponse,
  EventResponse,
  ForgeConnectionResponse,
  InvitationResponse,
  LinkResponse,
  MemberInvitationResponse,
  MemberResponse,
  MembershipPreviewResponse,
  MessageResponse,
  ModelChoiceRequest,
  ModelChoiceResponse,
  ModelProviderResponse,
  ModelResponse,
  Page,
  ProblemResponse,
  ProfileResponse,
  ProjectResponse,
  QuotaExceptionResponse,
  ReachableRepositoryResponse,
  ReplaceQuotaExceptionRequest,
  RepositoryResponse,
  RepositorySettings,
  RunResponse,
  RunSummaryResponse,
  SensitivePathsResponse,
  SessionResponse,
  TicketResponse,
  TicketSummaryResponse,
  TokenResponse,
  TranscriptEntryResponse,
  UpdateBudgetRequest,
  UpdateDefaultsRequest,
  UpdateForgeConnectionRequest,
  UpdateModelProviderRequest,
  UpdateProfileRequest,
  UpdateProjectRequest,
  UpdateSensitivePathsRequest,
  UpdateUserRequest,
  UpdateWebhookRequest,
  UserResponse,
  WebhookResponse,
  WorkspaceResponse,
  WorkspaceRole,
} from "../api/types";
import { managesMember, managesWorkspace } from "../roles";
import { NO_COST, sumCosts } from "../spend";
import type { FakeData } from "./data";

const W = "/api/v1/workspaces/:slug";

/** The event types of broker messages, which viewers do not read. */
const BROKER_EVENTS = "tech.therealm.fournil.message.";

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

/** A link the fake API hands out, its secret after the `#`. */
function link(page: "invite" | "reset" | "join"): LinkResponse {
  return {
    id: "0193c4e2-0000-7000-8000-0000000000c1",
    url: `${window.location.origin}/${page}#c2FtcGxlLXNlY3JldC1mb3ItdGhlLWZha2UtYXBp`,
    expiresAt: new Date(Date.now() + 7 * 24 * 3_600_000).toISOString(),
  };
}

export function problem(status: number, type: string, detail?: string): Response {
  const body: ProblemResponse = { type, title: type, status, ...(detail ? { detail } : {}) };
  return Response.json(body, {
    status,
    headers: { "Content-Type": "application/problem+json" },
  });
}

function notFound(what: string): Response {
  return problem(404, `${what}-not-found`);
}

function forbidden(): Response {
  return problem(403, "forbidden");
}

function noContent(): Response {
  return new HttpResponse(null, { status: 204 });
}

function stripFreeText<Ticket extends TicketSummaryResponse>(ticket: Ticket): Ticket {
  if (!ticket.attention) return ticket;
  const { detail: _, ...attention } = ticket.attention;
  return { ...ticket, attention: { ...attention, questions: [] } };
}

const DEFAULT_SETTINGS: RepositorySettings = {
  concurrency: 1,
  autoMerge: false,
  allowedAuthors: null,
  sensitivePaths: [],
  priorityLabels: [],
  allowedPaths: [],
  tooling: { kind: "default" },
};

/** The repositories attached to the workspace `id`. */
function attachedTo(data: FakeData, id: string | undefined): RepositoryResponse[] {
  if (id === undefined) return [];
  return data.repositories.filter((r) =>
    r.usage === "managed" ? data.holders[r.id] === id : data.contexts[r.id]?.includes(id),
  );
}

function detach(data: FakeData, workspaceId: string, id: string) {
  if (data.holders[id] === workspaceId) delete data.holders[id];
  data.contexts[id] = (data.contexts[id] ?? []).filter((holder) => holder !== workspaceId);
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
  return sumCosts(runs.map((run) => run.cost));
}

/** The API's handlers, serving `data` with the filters the contract declares. */
export function createHandlers(data: FakeData) {
  const ticket = (id: string) => data.tickets.find((t) => t.id === id);
  const repositoryIds = (projectId: string | null) =>
    data.repositories
      .filter((r) => projectId === null || r.projectIds.includes(projectId))
      .map((r) => r.id);

  /** Puts the repository in `projectIds` but `left`, or in the default project. */
  const assign = (repository: RepositoryResponse, projectIds: string[], left?: string) => {
    const kept = projectIds.filter((id) => id !== left);
    const fallback = data.projects.filter((p) => p.isDefault).map((p) => p.id);
    repository.projectIds = kept.length > 0 ? kept : fallback;
  };

  const nameTaken = (name: string, but?: string) =>
    data.projects.some((p) => p.id !== but && p.name.toLowerCase() === name.toLowerCase());

  const me = () => data.session.user?.id ?? "";

  /** The caller's workspace a slug names, current or earlier. */
  const workspace = (params: Record<string, unknown>): WorkspaceResponse | undefined => {
    const slug = String(params.slug);
    const current = data.renamed[slug] ?? slug;
    return data.workspaces.find((candidate) => candidate.slug === current);
  };

  const forReader =
    (params: Record<string, unknown>) =>
    <Ticket extends TicketSummaryResponse>(found: Ticket): Ticket =>
      workspace(params)?.role === "viewer" ? stripFreeText(found) : found;

  const membersOf = (id: string) => data.members[id] ?? [];

  const providersOf = (id: string) => data.modelProviders[id] ?? [];
  const connectionsOf = (id: string) => data.forgeConnections[id] ?? [];
  const budgetsOf = (id: string): BudgetResponse[] =>
    (data.budgets[id] ?? []).map((budget) => ({
      ...budget,
      usedByDefaults: data.defaults[id]?.budget?.id === budget.id,
      profileNames: (data.profiles[id] ?? [])
        .filter((profile) => profile.budget?.id === budget.id)
        .map(({ name }) => name),
    }));

  const picked = (id: string, budgetId: string | null | undefined) => {
    const budget = data.budgets[id]?.find((candidate) => candidate.id === budgetId);
    if (budget === undefined) return null;
    const { name, perTicketUsd, perDayUsd } = budget;
    return { id: budget.id, name, perTicketUsd, perDayUsd };
  };

  const profilesOf = (id: string) => data.profiles[id] ?? [];

  const offered = (provider: ModelProviderResponse): ModelResponse[] =>
    provider.kind === "openaiCompatible" ? provider.models : data.anthropicModels;

  const chosen = (
    seat: WorkspaceResponse,
    choice: ModelChoiceRequest | null | undefined,
  ): ModelChoiceResponse | null => {
    if (!choice) return null;
    const provider = providersOf(seat.id).find((candidate) => candidate.id === choice.providerId);
    return {
      providerId: choice.providerId,
      providerName: provider?.name ?? null,
      model: choice.model,
    };
  };

  /** What uses a model of `providerId` that `affected` picks, any of them by default. */
  const usedBy = (
    seat: WorkspaceResponse,
    providerId: string,
    affected: (model: string) => boolean = () => true,
  ): string[] => {
    const uses = (models: object) =>
      Object.values(models).some(
        (choice: ModelChoiceResponse | null | undefined) =>
          choice?.providerId === providerId && affected(choice.model),
      );
    const defaults = data.defaults[seat.id];
    return [
      ...(defaults && uses(defaults.models) ? ["defaults"] : []),
      ...profilesOf(seat.id)
        .filter((profile) => uses(profile.models))
        .map((profile) => profile.name),
    ];
  };

  const profileModels = (seat: WorkspaceResponse, request: CreateProfileRequest["models"]) => ({
    specCheck: chosen(seat, request?.specCheck),
    author: chosen(seat, request?.author),
    reviewer: chosen(seat, request?.reviewer),
  });

  const taken = (slug: string) =>
    data.workspaces.some((candidate) => candidate.slug === slug) ||
    data.joinable.some((candidate) => candidate.slug === slug) ||
    slug in data.renamed;

  /** Why the caller may not give `role` to the member `userId`, or remove them. */
  const refusal = (
    seat: WorkspaceResponse,
    userId: string,
    role: WorkspaceRole | undefined,
  ): Response | undefined => {
    const members = membersOf(seat.id);
    const target = members.find((candidate) => candidate.userId === userId);
    if (target === undefined) return notFound("member");
    const self = userId === me();
    if (!self || role !== undefined) {
      if (!managesMember(seat.role, target.role)) return forbidden();
      if (role !== undefined && !managesMember(seat.role, role)) return forbidden();
    }
    const owners = members.filter((candidate) => candidate.role === "owner").length;
    if (target.role === "owner" && role !== "owner" && owners === 1) {
      return problem(409, "last-owner");
    }
    return undefined;
  };

  return [
    http.get("/api/v1/session", () => HttpResponse.json<SessionResponse>(data.session)),

    http.get("/api/v1/workspaces", () => HttpResponse.json<WorkspaceResponse[]>(data.workspaces)),

    http.post("/api/v1/workspaces", async ({ request }) => {
      const body = (await request.json()) as { slug: string; name: string };
      if (taken(body.slug)) return problem(409, "slug-taken");
      const created: WorkspaceResponse = {
        id: crypto.randomUUID(),
        slug: body.slug,
        name: body.name,
        role: "owner",
        createdAt: new Date().toISOString(),
      };
      data.workspaces.push(created);
      data.members[created.id] = [
        {
          userId: me(),
          email: data.session.user?.email ?? "",
          role: "owner",
          joinedAt: created.createdAt,
          password: true,
          providers: [],
        },
      ];
      return HttpResponse.json<WorkspaceResponse>(created, { status: 201 });
    }),

    http.post("/api/v1/membership-previews", () => {
      const joining = data.joinable[0] ?? data.workspaces[0];
      return joining
        ? HttpResponse.json<MembershipPreviewResponse>({
            workspaceName: joining.name,
            role: joining.role,
          })
        : problem(422, "invalid-link");
    }),

    http.post("/api/v1/memberships", () => {
      const joined = data.joinable.shift();
      if (joined === undefined) {
        const mine = data.workspaces[0];
        return mine ? HttpResponse.json<WorkspaceResponse>(mine) : problem(422, "invalid-link");
      }
      data.workspaces.push(joined);
      return HttpResponse.json<WorkspaceResponse>(joined, { status: 201 });
    }),

    http.all(`${W}/*`, ({ params }) => (workspace(params) ? undefined : notFound("workspace"))),

    http.get(W, ({ params }) => {
      const found = workspace(params);
      return found ? HttpResponse.json<WorkspaceResponse>(found) : notFound("workspace");
    }),

    http.put(W, async ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (found.role !== "owner" && found.role !== "admin") return forbidden();
      const body = (await request.json()) as { slug: string; name: string };
      if (body.slug !== found.slug && taken(body.slug)) return problem(409, "slug-taken");
      if (body.slug !== found.slug) data.renamed[found.slug] = body.slug;
      for (const [earlier, current] of Object.entries(data.renamed)) {
        if (current === found.slug) data.renamed[earlier] = body.slug;
      }
      found.slug = body.slug;
      found.name = body.name;
      return HttpResponse.json<WorkspaceResponse>(found);
    }),

    http.delete(W, ({ params }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (found.role !== "owner") return forbidden();
      data.workspaces = data.workspaces.filter((candidate) => candidate.id !== found.id);
      return noContent();
    }),

    http.get(`${W}/forge-connections`, ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      return HttpResponse.json<Page<ForgeConnectionResponse>>(
        paginate(connectionsOf(found.id), new URL(request.url)),
      );
    }),

    http.post(`${W}/forge-connections`, async ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      const body = (await request.json()) as CreateForgeConnectionRequest;
      if (body.manifestCode === "used") {
        return problem(422, "invalid", "manifestCode: GitHub no longer holds this manifest code");
      }
      if (body.credential === "refused") {
        return problem(422, "invalid", "credential: GitLab refused this token");
      }
      if (connectionsOf(found.id).some((connection) => connection.name === body.name)) {
        return problem(409, "name-taken");
      }
      const now = new Date().toISOString();
      const created: ForgeConnectionResponse = {
        id: crypto.randomUUID(),
        name: body.name,
        kind: body.kind,
        url: body.kind === "gitlabToken" ? (body.url ?? "") : "https://github.com",
        account: body.kind === "githubApp" ? body.name : "fake-bot",
        installUrl:
          body.kind === "githubApp"
            ? `https://github.com/apps/${body.name}/installations/new`
            : null,
        scopes: body.kind === "gitlabToken" ? ["api"] : [],
        expiresAt: null,
        expiresWithinDays: null,
        checkedAt: now,
        listedAt: now,
        unusableReason: null,
        switchableRepositories: 0,
        creatorId: me(),
        createdAt: now,
        updatedAt: now,
      };
      data.forgeConnections[found.id] = [...connectionsOf(found.id), created];
      return HttpResponse.json(created, { status: 201 });
    }),

    http.patch(`${W}/forge-connections/:connectionId`, async ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      const connection = connectionsOf(found.id).find(
        (candidate) => candidate.id === String(params.connectionId),
      );
      if (connection === undefined) return notFound("connection");
      const body = (await request.json()) as UpdateForgeConnectionRequest;
      if (body.credential === "refused") {
        return problem(422, "invalid", "credential: GitLab refused this token");
      }
      if (body.name) connection.name = body.name;
      if (body.credential) {
        connection.checkedAt = new Date().toISOString();
        connection.unusableReason = null;
        connection.expiresAt = null;
        connection.expiresWithinDays = null;
      }
      connection.updatedAt = new Date().toISOString();
      return HttpResponse.json(connection);
    }),

    http.delete(`${W}/forge-connections/:connectionId`, ({ params }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      const id = String(params.connectionId);
      data.forgeConnections[found.id] = connectionsOf(found.id).filter((c) => c.id !== id);
      for (const repository of attachedTo(data, found.id)) {
        if (repository.connectionId === id) detach(data, found.id, repository.id);
      }
      return noContent();
    }),

    http.get(`${W}/model-providers`, ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      return HttpResponse.json<Page<ModelProviderResponse>>(
        paginate(providersOf(found.id), new URL(request.url)),
      );
    }),

    http.post(`${W}/model-providers`, async ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      const body = (await request.json()) as CreateModelProviderRequest;
      if (body.credential === "refused") {
        return problem(422, "invalid", "credential: the provider refused this credential");
      }
      if (providersOf(found.id).some((provider) => provider.name === body.name)) {
        return problem(409, "name-taken");
      }
      const now = new Date().toISOString();
      const created: ModelProviderResponse = {
        id: crypto.randomUUID(),
        name: body.name,
        kind: body.kind,
        baseUrl: body.baseUrl ?? null,
        credentialStored: Boolean(body.credential),
        models: (body.models ?? []).map((model) => ({
          id: model.id,
          inputUsdPerMtok: model.inputUsdPerMtok ?? null,
          outputUsdPerMtok: model.outputUsdPerMtok ?? null,
        })),
        creatorId: me(),
        createdAt: now,
        updatedAt: now,
      };
      data.modelProviders[found.id] = [...providersOf(found.id), created];
      return HttpResponse.json(created, { status: 201 });
    }),

    http.patch(`${W}/model-providers/:providerId`, async ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      const provider = providersOf(found.id).find((p) => p.id === String(params.providerId));
      if (provider === undefined) return notFound("provider");
      const body = (await request.json()) as UpdateModelProviderRequest;
      if (body.credential === "refused") {
        return problem(422, "invalid", "credential: the provider refused this credential");
      }
      if (body.credential === "too-many") {
        return HttpResponse.json(
          { type: "too-many-checks", title: "wait", status: 429 },
          { status: 429, headers: { "Retry-After": "540" } },
        );
      }
      const moved = body.baseUrl !== undefined && body.baseUrl !== provider.baseUrl;
      if (moved && provider.credentialStored && !body.credential) {
        return problem(422, "invalid", "credential: send the key again with a new base URL");
      }
      if (body.models) {
        const kept = new Set(body.models.map((model) => model.id));
        const users = usedBy(found, provider.id, (model) => !kept.has(model));
        if (users.length > 0) return problem(409, "provider-in-use", users.join(", "));
        provider.models = body.models.map((model) => ({
          id: model.id,
          inputUsdPerMtok: model.inputUsdPerMtok ?? null,
          outputUsdPerMtok: model.outputUsdPerMtok ?? null,
        }));
      }
      if (body.name) provider.name = body.name;
      if (body.baseUrl) provider.baseUrl = body.baseUrl;
      if (body.credential) provider.credentialStored = true;
      provider.updatedAt = new Date().toISOString();
      return HttpResponse.json(provider);
    }),

    http.delete(`${W}/model-providers/:providerId`, ({ params }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      const id = String(params.providerId);
      const users = usedBy(found, id);
      if (users.length > 0) return problem(409, "provider-in-use", users.join(", "));
      data.modelProviders[found.id] = providersOf(found.id).filter((p) => p.id !== id);
      return noContent();
    }),

    http.get(`${W}/model-providers/:providerId/models`, ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      const provider = providersOf(found.id).find((p) => p.id === String(params.providerId));
      if (provider === undefined) return notFound("provider");
      return HttpResponse.json<Page<ModelResponse>>(
        paginate(offered(provider), new URL(request.url)),
      );
    }),

    http.get(`${W}/budgets`, ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      return HttpResponse.json<Page<BudgetResponse>>(
        paginate(budgetsOf(found.id), new URL(request.url)),
      );
    }),

    http.post(`${W}/budgets`, async ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      const body = (await request.json()) as CreateBudgetRequest;
      if (budgetsOf(found.id).some((budget) => budget.name === body.name)) {
        return problem(409, "name-taken");
      }
      const now = new Date().toISOString();
      const created: BudgetResponse = {
        id: crypto.randomUUID(),
        name: body.name,
        perTicketUsd: body.perTicketUsd ?? null,
        perDayUsd: body.perDayUsd ?? null,
        spentToday: NO_COST,
        usedByDefaults: false,
        profileNames: [],
        createdAt: now,
        updatedAt: now,
      };
      data.budgets[found.id] = [...budgetsOf(found.id), created];
      return HttpResponse.json(created, { status: 201 });
    }),

    http.put(`${W}/budgets/:budgetId`, async ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      const body = (await request.json()) as UpdateBudgetRequest;
      const id = String(params.budgetId);
      data.budgets[found.id] = budgetsOf(found.id).map((budget) =>
        budget.id === id
          ? {
              ...budget,
              name: body.name,
              perTicketUsd: body.perTicketUsd ?? null,
              perDayUsd: body.perDayUsd ?? null,
              updatedAt: new Date().toISOString(),
            }
          : budget,
      );
      const changed = budgetsOf(found.id).find((budget) => budget.id === id);
      return changed ? HttpResponse.json(changed) : notFound("budget");
    }),

    http.delete(`${W}/budgets/:budgetId`, ({ params }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      const budget = budgetsOf(found.id).find(({ id }) => id === String(params.budgetId));
      const holders = [
        ...(budget?.usedByDefaults ? ["defaults"] : []),
        ...(budget?.profileNames ?? []),
      ];
      if (holders.length > 0) return problem(409, "budget-in-use", holders.join(", "));
      data.budgets[found.id] = budgetsOf(found.id).filter((other) => other !== budget);
      return noContent();
    }),

    http.get(`${W}/defaults`, ({ params }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      return HttpResponse.json<DefaultsResponse>(
        data.defaults[found.id] ?? {
          models: { specCheck: null, author: null, reviewer: null },
          attempts: null,
          budget: null,
          updatedAt: null,
        },
      );
    }),

    http.put(`${W}/defaults`, async ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      const body = (await request.json()) as UpdateDefaultsRequest;
      const saved: DefaultsResponse = {
        models: {
          specCheck: chosen(found, body.models.specCheck),
          author: chosen(found, body.models.author),
          reviewer: chosen(found, body.models.reviewer),
        },
        attempts: body.attempts ?? 4,
        budget: picked(found.id, body.budgetId),
        updatedAt: new Date().toISOString(),
      };
      data.defaults[found.id] = saved;
      return HttpResponse.json(saved);
    }),

    http.get(`${W}/profiles`, ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      return HttpResponse.json<Page<ProfileResponse>>(
        paginate(profilesOf(found.id), new URL(request.url)),
      );
    }),

    http.post(`${W}/profiles`, async ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      const body = (await request.json()) as CreateProfileRequest;
      if (profilesOf(found.id).some((profile) => profile.name === body.name)) {
        return problem(409, "name-taken");
      }
      const now = new Date().toISOString();
      const created: ProfileResponse = {
        name: body.name,
        label: `fournil::profile::${body.name}`,
        models: profileModels(found, body.models),
        attempts: body.attempts ?? 4,
        budget: picked(found.id, body.budgetId),
        createdAt: now,
        updatedAt: now,
      };
      data.profiles[found.id] = [...profilesOf(found.id), created];
      return HttpResponse.json(created, { status: 201 });
    }),

    http.put(`${W}/profiles/:profileName`, async ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      const profile = profilesOf(found.id).find((p) => p.name === String(params.profileName));
      if (profile === undefined) return notFound("profile");
      const body = (await request.json()) as UpdateProfileRequest;
      profile.models = profileModels(found, body.models);
      profile.attempts = body.attempts ?? 4;
      profile.budget = picked(found.id, body.budgetId);
      profile.updatedAt = new Date().toISOString();
      return HttpResponse.json(profile);
    }),

    http.delete(`${W}/profiles/:profileName`, ({ params }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      data.profiles[found.id] = profilesOf(found.id).filter(
        (profile) => profile.name !== String(params.profileName),
      );
      return noContent();
    }),

    http.get(`${W}/members`, ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (found.role !== "owner" && found.role !== "admin") return forbidden();
      return HttpResponse.json<Page<MemberResponse>>(
        paginate(membersOf(found.id), new URL(request.url)),
      );
    }),

    http.put(`${W}/members/:userId`, async ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      const { role } = (await request.json()) as { role: WorkspaceRole };
      const userId = String(params.userId);
      const refused = refusal(found, userId, role);
      if (refused) return refused;
      data.members[found.id] = membersOf(found.id).map((candidate) =>
        candidate.userId === userId ? { ...candidate, role } : candidate,
      );
      if (userId === me()) found.role = role;
      return noContent();
    }),

    http.delete(`${W}/members/:userId`, ({ params }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      const userId = String(params.userId);
      const refused = refusal(found, userId, undefined);
      if (refused) return refused;
      data.members[found.id] = membersOf(found.id).filter(
        (candidate) => candidate.userId !== userId,
      );
      if (userId === me()) {
        data.workspaces = data.workspaces.filter((candidate) => candidate.id !== found.id);
      }
      return noContent();
    }),

    http.get(`${W}/invitations`, ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      return HttpResponse.json<Page<MemberInvitationResponse>>(
        paginate(data.memberInvitations[found.id] ?? [], new URL(request.url)),
      );
    }),

    http.post(`${W}/invitations`, async ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      const body = (await request.json()) as { email: string; role: WorkspaceRole };
      if (!managesMember(found.role, body.role)) return forbidden();
      const created = link("join");
      data.memberInvitations[found.id] = [
        {
          id: crypto.randomUUID(),
          email: body.email,
          role: body.role,
          creatorId: me(),
          createdAt: new Date().toISOString(),
          expiresAt: created.expiresAt,
          usedAt: null,
          userId: null,
        },
        ...(data.memberInvitations[found.id] ?? []),
      ];
      return HttpResponse.json<LinkResponse>(created, { status: 201 });
    }),

    http.delete(`${W}/invitations/:invitationId`, ({ params }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      data.memberInvitations[found.id] = (data.memberInvitations[found.id] ?? []).filter(
        (candidate) => candidate.id !== params.invitationId,
      );
      return noContent();
    }),

    http.delete(`${W}/repositories/:repositoryId`, ({ params }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      const id = String(params.repositoryId);
      detach(data, found.id, id);
      return noContent();
    }),

    http.post(`${W}/repositories`, async ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      const body = (await request.json()) as AttachRepositoriesRequest;
      const connection = connectionsOf(found.id).find((c) => c.id === body.connectionId);
      if (connection === undefined) return notFound("connection");
      const forge = new URL(connection.url).host;
      const held = body.paths.find((path) => {
        const holder = data.holders[`${forge}:${path}`];
        return body.usage === "managed" && holder !== undefined && holder !== found.id;
      });
      if (held !== undefined) return problem(409, "held-elsewhere", held);
      for (const path of body.paths) {
        const id = `${forge}:${path}`;
        data.repositories = data.repositories.filter((r) => r.id !== id);
        data.repositories.push({
          id,
          forgeId: forge,
          forgeKind: connection.kind === "gitlabToken" ? "gitlab" : "github",
          path,
          url: `${connection.url}/${path}`,
          projectIds: data.projects.filter((p) => p.isDefault).map((p) => p.id),
          usage: body.usage,
          connectionId: connection.id,
          activeRuns: 0,
          settings: body.usage === "managed" ? { ...DEFAULT_SETTINGS } : null,
        });
        if (body.usage === "managed") data.holders[id] = found.id;
        else data.contexts[id] = [...(data.contexts[id] ?? []), found.id];
      }
      return noContent();
    }),

    http.put(`${W}/repositories/:repositoryId/settings`, async ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      const repository = data.repositories.find((r) => r.id === params.repositoryId);
      if (repository === undefined) return notFound("repository");
      repository.settings = (await request.json()) as RepositorySettings;
      return noContent();
    }),

    http.get(`${W}/forge-connections/:connectionId/repositories`, ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      const connection = connectionsOf(found.id).find((c) => c.id === params.connectionId);
      if (connection === undefined) return notFound("connection");
      const url = new URL(request.url);
      const q = (url.searchParams.get("q") ?? "").toLowerCase();
      const forge = new URL(connection.url).host;
      const attached = attachedTo(data, found.id);
      const items = (data.reachable[forge] ?? [])
        .filter(({ path }) => path.toLowerCase().includes(q))
        .map(({ path, administered }): ReachableRepositoryResponse => {
          const id = `${forge}:${path}`;
          const holder = data.holders[id];
          return {
            path,
            administered,
            attachedAs: attached.find((r) => r.id === id)?.usage ?? null,
            managedElsewhere: holder !== undefined && holder !== found.id,
          };
        });
      return HttpResponse.json<Page<ReachableRepositoryResponse>>(paginate(items, url));
    }),

    http.get(`${W}/sensitive-paths`, () =>
      HttpResponse.json<SensitivePathsResponse>(data.sensitivePaths),
    ),

    http.put(`${W}/sensitive-paths`, async ({ params, request }) => {
      const found = workspace(params);
      if (found === undefined) return notFound("workspace");
      if (!managesWorkspace(found.role)) return forbidden();
      const { paths } = (await request.json()) as UpdateSensitivePathsRequest;
      data.sensitivePaths = { ...data.sensitivePaths, paths };
      return noContent();
    }),

    http.get(`${W}/webhooks`, ({ request }) =>
      HttpResponse.json<Page<WebhookResponse>>(paginate(data.webhooks, new URL(request.url))),
    ),

    http.post(`${W}/webhooks`, async ({ request }) => {
      const body = (await request.json()) as CreateWebhookRequest;
      if (data.webhooks.some((webhook) => webhook.name === body.name)) {
        return problem(409, "name-taken");
      }
      if (!body.url.startsWith("https://")) return problem(422, "invalid", "url: not a URL");
      const now = new Date().toISOString();
      const created: WebhookResponse = {
        id: crypto.randomUUID(),
        name: body.name,
        kind: body.kind,
        failure: null,
        creatorId: me(),
        createdAt: now,
        updatedAt: now,
      };
      data.webhooks = [...data.webhooks, created];
      return HttpResponse.json(created, { status: 201 });
    }),

    http.patch(`${W}/webhooks/:webhookId`, async ({ params, request }) => {
      const webhook = data.webhooks.find((candidate) => candidate.id === params.webhookId);
      if (webhook === undefined) return notFound("webhook");
      const body = (await request.json()) as UpdateWebhookRequest;
      if (body.name) webhook.name = body.name;
      if (body.url) webhook.failure = null;
      return HttpResponse.json(webhook);
    }),

    http.delete(`${W}/webhooks/:webhookId`, ({ params }) => {
      data.webhooks = data.webhooks.filter((webhook) => webhook.id !== params.webhookId);
      return noContent();
    }),

    http.get(`${W}/projects`, ({ request }) =>
      HttpResponse.json<Page<ProjectResponse>>(paginate(data.projects, new URL(request.url))),
    ),

    http.get(`${W}/projects/:projectId`, ({ params }) => {
      const project = data.projects.find((p) => p.id === params.projectId);
      return project ? HttpResponse.json<ProjectResponse>(project) : notFound("project");
    }),

    http.post(`${W}/projects`, async ({ request }) => {
      const { name } = (await request.json()) as CreateProjectRequest;
      if (nameTaken(name)) return problem(409, "name-taken");
      const [first] = data.projects;
      if (first === undefined) return notFound("project");
      const id = crypto.randomUUID();
      data.projects.push({ ...first, id, name, isDefault: false, repositories: 0 });
      return HttpResponse.json({ id }, { status: 201 });
    }),

    http.put(`${W}/projects/:projectId`, async ({ params, request }) => {
      const { name } = (await request.json()) as UpdateProjectRequest;
      const project = data.projects.find((p) => p.id === params.projectId);
      if (project === undefined) return notFound("project");
      if (nameTaken(name, project.id)) return problem(409, "name-taken");
      project.name = name;
      return noContent();
    }),

    http.delete(`${W}/projects/:projectId`, ({ params }) => {
      const id = String(params.projectId);
      const held = data.repositories.filter((r) => r.projectIds.includes(id));
      const busy = held.find((r) => r.activeRuns > 0);
      if (busy) return problem(409, "run-in-progress", busy.path);
      data.projects = data.projects.filter((p) => p.id !== id);
      for (const repository of held) assign(repository, repository.projectIds, id);
      return noContent();
    }),

    http.put(`${W}/default-project`, async ({ request }) => {
      const { projectId } = (await request.json()) as { projectId: string };
      for (const project of data.projects) project.isDefault = project.id === projectId;
      return noContent();
    }),

    http.put(`${W}/repositories/:repositoryId/projects`, async ({ params, request }) => {
      const { projectIds } = (await request.json()) as { projectIds: string[] };
      const repository = data.repositories.find((r) => r.id === params.repositoryId);
      if (repository === undefined) return notFound("repository");
      const leaves = repository.projectIds.some((id) => !projectIds.includes(id));
      if (leaves && repository.activeRuns > 0) {
        return problem(409, "run-in-progress", repository.path);
      }
      assign(repository, projectIds);
      return noContent();
    }),

    http.get(`${W}/repositories`, ({ params, request }) => {
      const holder = workspace(params)?.id;
      const url = new URL(request.url);
      const project = url.searchParams.get("projectId");
      const usage = url.searchParams.get("usage");
      const q = url.searchParams.get("q")?.toLowerCase();
      const repositories = attachedTo(data, holder).filter(
        (r) =>
          (usage === null || r.usage === usage) &&
          (project === null || r.projectIds.includes(project)) &&
          (!q || r.path.toLowerCase().includes(q)),
      );
      return HttpResponse.json<Page<RepositoryResponse>>(paginate(repositories, url));
    }),

    http.get(`${W}/repositories/:repositoryId`, ({ params }) => {
      const repository = data.repositories.find((r) => r.id === params.repositoryId);
      return repository
        ? HttpResponse.json<RepositoryResponse>(repository)
        : notFound("repository");
    }),

    http.get(`${W}/tickets`, ({ params, request }) => {
      const url = new URL(request.url);
      const shown = forReader(params);
      const inProject = repositoryIds(url.searchParams.get("projectId"));
      const attention = flag(url, "attention");
      const states = oneOf(url, "state");
      const repositories = oneOf(url, "repositoryId");
      const profiles = oneOf(url, "profileName");
      const since = url.searchParams.get("since");
      const q = url.searchParams.get("q")?.toLowerCase().replace(/^#/, "");
      const tickets = data.tickets.filter(
        (t) =>
          inProject.includes(t.repositoryId) &&
          repositories(t.repositoryId) &&
          states(t.state) &&
          profiles(t.profileName ?? "defaults") &&
          (since === null || (t.since ?? "") >= since) &&
          (!q || (t.title ?? "").toLowerCase().includes(q) || String(t.issue) === q) &&
          (attention === undefined ||
            (t.attention !== null && t.attention !== undefined) === attention),
      );
      return HttpResponse.json<Page<TicketSummaryResponse>>(paginate(tickets.map(shown), url));
    }),

    http.get(`${W}/tickets/:ticketId`, ({ params }) => {
      const found = ticket(String(params.ticketId));
      return found
        ? HttpResponse.json<TicketResponse>(forReader(params)(found))
        : notFound("ticket");
    }),

    http.get(`${W}/runs`, ({ request }) => {
      const url = new URL(request.url);
      const inProject = repositoryIds(url.searchParams.get("projectId"));
      const repositories = oneOf(url, "repositoryId");
      const ticketId = url.searchParams.get("ticketId");
      const active = flag(url, "active");
      const since = url.searchParams.get("since");
      const runs = data.runs.filter(
        (r) =>
          inProject.includes(r.repositoryId) &&
          repositories(r.repositoryId) &&
          (ticketId === null || r.ticketId === ticketId) &&
          (active === undefined || (r.end === null || r.end === undefined) === active) &&
          (since === null || r.startedAt >= since),
      );
      return HttpResponse.json<Page<RunSummaryResponse>>(paginate(runs, url));
    }),

    http.get(`${W}/runs/:runId`, ({ params }) => {
      const run = data.runs.find((r) => r.id === params.runId);
      return run ? HttpResponse.json<RunResponse>(run) : notFound("run");
    }),

    http.get(`${W}/runs/:runId/transcript`, ({ params, request }) => {
      if (workspace(params)?.role === "viewer") return forbidden();
      const entries = data.transcripts[String(params.runId)];
      return entries
        ? HttpResponse.json<Page<TranscriptEntryResponse>>(paginate(entries, new URL(request.url)))
        : notFound("run");
    }),

    http.get(`${W}/messages`, ({ params, request }) => {
      if (workspace(params)?.role === "viewer") return forbidden();
      const url = new URL(request.url);
      const project = url.searchParams.get("projectId");
      const repositories = oneOf(url, "repositoryId");
      const ticketId = url.searchParams.get("ticketId");
      const runId = url.searchParams.get("runId");
      const direction = url.searchParams.get("direction") ?? "all";
      const q = url.searchParams.get("q")?.toLowerCase();
      const side = (s: { repositoryId: string; ticketId: string; runId: string }) =>
        repositories(s.repositoryId) &&
        (ticketId === null || s.ticketId === ticketId) &&
        (runId === null || s.runId === runId);
      const messages = data.messages.filter(
        (m) =>
          (project === null || m.projectIds.includes(project)) &&
          (!q || m.text.toLowerCase().includes(q)) &&
          ((direction !== "received" && side(m)) || (direction !== "sent" && m.reads.some(side))),
      );
      return HttpResponse.json<Page<MessageResponse>>(paginate(messages, url));
    }),

    http.get(`${W}/events`, ({ params, request }) => {
      const url = new URL(request.url);
      const viewer = workspace(params)?.role === "viewer";
      const types = oneOf(url, "type");
      const repositories = oneOf(url, "repositoryId");
      const ticketId = url.searchParams.get("ticketId");
      const runId = url.searchParams.get("runId");
      const attention = flag(url, "needsAttention");
      const events = data.events.filter(
        (e) =>
          types(e.type) &&
          !(viewer && e.type.startsWith(BROKER_EVENTS)) &&
          (url.searchParams.get("repositoryId") === null || repositories(e.repositoryId)) &&
          (ticketId === null || e.ticketId === ticketId) &&
          (runId === null || e.runId === runId) &&
          (attention === undefined || e.needsAttention === attention),
      );
      return HttpResponse.json<Page<EventResponse>>(paginate(events, url));
    }),

    http.get(`${W}/costs`, ({ params, request }) => {
      const url = new URL(request.url);
      if (url.searchParams.get("groupBy") === "profile") {
        const profiles = profilesOf(workspace(params)?.id ?? "").map(({ name }) => name);
        const from = url.searchParams.get("since") ?? "";
        const spent = ["defaults", ...profiles].map((key) => {
          const counted = data.runs.filter((run) => {
            const ticket = data.tickets.find(({ id }) => id === run.ticketId);
            return run.startedAt >= from && (ticket?.profileName ?? "defaults") === key;
          });
          return {
            key,
            cost: counted.length > 0 ? costOf(counted) : NO_COST,
            runs: counted.length,
          };
        });
        return HttpResponse.json<Page<CostGroupResponse>>(paginate(spent, url));
      }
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

    http.delete("/api/v1/session", () => new HttpResponse(null, { status: 204 })),

    http.post("/api/v1/session", () => new HttpResponse(null, { status: 204 })),

    http.get("/api/v1/tokens", ({ request }) =>
      HttpResponse.json<Page<TokenResponse>>(paginate(data.tokens, new URL(request.url))),
    ),

    http.post("/api/v1/tokens", async ({ request }) => {
      const body = (await request.json()) as CreateTokenRequest;
      const now = new Date();
      const created: TokenResponse = {
        id: "0193c4e2-7b5a-7c3e-9f1d-2a4b6c8d0e20",
        name: body.name,
        workspaceId: body.workspaceId,
        createsTickets: body.createsTickets ?? false,
        createdAt: now.toISOString(),
        expiresAt: new Date(now.getTime() + body.expiresInDays * 24 * 3_600_000).toISOString(),
        lastUsedAt: null,
      };
      return HttpResponse.json<CreatedTokenResponse>(
        { ...created, token: "fournil_c2FtcGxlLXRva2VuLWZvci10aGUtZmFrZS1hcGktb25seQ" },
        { status: 201 },
      );
    }),

    http.delete("/api/v1/tokens/:tokenId", () => new HttpResponse(null, { status: 204 })),

    http.get("/api/v1/users", ({ request }) =>
      HttpResponse.json<Page<UserResponse>>(paginate(data.users, new URL(request.url))),
    ),

    http.patch("/api/v1/users/:userId", async ({ params, request }) => {
      const change = (await request.json()) as UpdateUserRequest;
      const user = data.users.find((candidate) => candidate.id === params.userId);
      if (user === undefined) return notFound(`user ${String(params.userId)}`);
      const updated: UserResponse = {
        ...user,
        ...(change.active === undefined || change.active === null ? {} : { active: change.active }),
        ...(change.admin === undefined || change.admin === null
          ? {}
          : { instanceRole: change.admin ? "admin" : null }),
      };
      return HttpResponse.json<UserResponse>(updated);
    }),

    http.post("/api/v1/users/:userId/password-resets", () =>
      HttpResponse.json<LinkResponse>(link("reset"), { status: 201 }),
    ),

    http.post("/api/v1/users", () =>
      HttpResponse.json<UserResponse>(data.users[1] as UserResponse, { status: 201 }),
    ),

    http.post("/api/v1/password-changes", () => new HttpResponse(null, { status: 204 })),

    http.delete("/api/v1/identities/:identityId", () => new HttpResponse(null, { status: 204 })),

    http.get("/api/v1/default-quotas", () =>
      HttpResponse.json<DefaultQuotasResponse>(data.defaultQuotas),
    ),

    http.get("/api/v1/quota-exceptions", ({ request }) =>
      HttpResponse.json<Page<QuotaExceptionResponse>>(
        paginate(data.quotaExceptions, new URL(request.url)),
      ),
    ),

    http.put("/api/v1/quota-exceptions/:userId", async ({ params, request }) => {
      const body = (await request.json()) as ReplaceQuotaExceptionRequest;
      const exception: QuotaExceptionResponse = {
        userId: String(params.userId),
        concurrentRuns: body.concurrentRuns ?? null,
        runMinutes: body.runMinutes ?? null,
      };
      data.quotaExceptions = [
        ...data.quotaExceptions.filter((other) => other.userId !== exception.userId),
        exception,
      ];
      return HttpResponse.json(exception);
    }),

    http.delete("/api/v1/quota-exceptions/:userId", ({ params }) => {
      data.quotaExceptions = data.quotaExceptions.filter((e) => e.userId !== params.userId);
      return noContent();
    }),

    http.get("/api/v1/invitations", ({ request }) =>
      HttpResponse.json<Page<InvitationResponse>>(paginate(data.invitations, new URL(request.url))),
    ),

    http.post("/api/v1/invitations", () =>
      HttpResponse.json<LinkResponse>(link("invite"), { status: 201 }),
    ),

    http.delete("/api/v1/invitations/:invitationId", () => new HttpResponse(null, { status: 204 })),
  ];
}
