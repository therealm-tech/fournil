import type {
  BudgetResponse,
  DefaultQuotasResponse,
  DefaultsResponse,
  EventResponse,
  ForgeConnectionResponse,
  InvitationResponse,
  MemberInvitationResponse,
  MemberResponse,
  MessageResponse,
  ModelProviderResponse,
  ModelResponse,
  ProfileResponse,
  ProjectResponse,
  QuotaExceptionResponse,
  RepositoryResponse,
  RunResponse,
  SensitivePathsResponse,
  SessionResponse,
  TicketResponse,
  TokenResponse,
  TranscriptEntryResponse,
  UserResponse,
  WebhookResponse,
  WorkspaceResponse,
  WorkspaceRole,
} from "../api/types";

/** A repository a connection reaches; who manages it comes from `FakeData.holders`. */
export interface FakeReachable {
  path: string;
  administered: boolean;
}

export interface FakeData {
  session: SessionResponse;
  /** The signed-in account's workspaces. Every one of them serves the same content below. */
  workspaces: WorkspaceResponse[];
  /** Workspaces the next member invitation joins, the first one first. */
  joinable: WorkspaceResponse[];
  /** The current slug of each earlier one. */
  renamed: Record<string, string>;
  /** By workspace id. */
  members: Record<string, MemberResponse[]>;
  /** By workspace id. */
  memberInvitations: Record<string, MemberInvitationResponse[]>;
  /** What every connection to a forge reaches, by the forge's address. */
  reachable: Record<string, FakeReachable[]>;
  /** The id of the workspace managing each repository, by repository id. */
  holders: Record<string, string>;
  /** The ids of the workspaces reading each repository as context, by repository id. */
  contexts: Record<string, string[]>;
  users: UserResponse[];
  defaultQuotas: DefaultQuotasResponse;
  quotaExceptions: QuotaExceptionResponse[];
  tokens: TokenResponse[];
  invitations: InvitationResponse[];
  projects: ProjectResponse[];
  sensitivePaths: SensitivePathsResponse;
  webhooks: WebhookResponse[];
  repositories: RepositoryResponse[];
  tickets: TicketResponse[];
  runs: RunResponse[];
  transcripts: Record<string, TranscriptEntryResponse[]>;
  messages: MessageResponse[];
  events: EventResponse[];
  /** By workspace id. */
  forgeConnections: Record<string, ForgeConnectionResponse[]>;
  /** By workspace id. */
  modelProviders: Record<string, ModelProviderResponse[]>;
  /** pi's Anthropic models, which every Anthropic provider offers. */
  anthropicModels: ModelResponse[];
  /** By workspace id; absent until they are set. */
  defaults: Record<string, DefaultsResponse>;
  /** By workspace id; what picks each is read from the defaults and the profiles. */
  budgets: Record<string, BudgetResponse[]>;
  /** By workspace id. */
  profiles: Record<string, ProfileResponse[]>;
}

export const ANTHROPIC_PROVIDER = "0193c4e2-0000-7000-8000-0000000000e1";
export const LOCAL_PROVIDER = "0193c4e2-0000-7000-8000-0000000000e2";
export const STANDARD_BUDGET = "0193c4e2-0000-7000-8000-0000000000b1";
export const SMALL_BUDGET = "0193c4e2-0000-7000-8000-0000000000b2";

export const GITHUB_CONNECTION = "0193c4e2-0000-7000-8000-0000000000c1";

export const PROJECT = "0193c4e2-0000-7000-8000-0000000000d1";
export const PAYMENTS = "0193c4e2-0000-7000-8000-0000000000d2";

const MARA: UserResponse = {
  id: "0193c4e2-0000-7000-8000-000000000002",
  email: "mara@acme.example",
  instanceRole: "admin",
  active: true,
  hasPassword: true,
  identities: [
    { id: "0193c4e2-0000-7000-8000-0000000000b1", providerId: "github", handle: "mara" },
  ],
};
const NOW = Date.now();

export const ACME = "0193c4e2-0000-7000-8000-0000000000f1";

function anthropic(model: string) {
  return { providerId: ANTHROPIC_PROVIDER, providerName: "anthropic", model };
}
export const LABS = "0193c4e2-0000-7000-8000-0000000000f2";

function member(
  userId: string,
  email: string,
  role: MemberResponse["role"],
  fields: Partial<MemberResponse> = {},
): MemberResponse {
  return {
    userId,
    email,
    role,
    joinedAt: minutesAgo(30 * 24 * 60),
    password: true,
    providers: [],
    ...fields,
  };
}

export function minutesAgo(minutes: number): string {
  return new Date(NOW - minutes * 60_000).toISOString();
}

export function repositoryId(name: string): string {
  return `github.com:acme/${name}`;
}

export function ticketId(name: string, issue: number): string {
  return `${repositoryId(name)}#${issue}`;
}

export function runId(suffix: string): string {
  return `0193b7f3-0000-7000-8000-0000${suffix.padStart(8, "0")}`;
}

function repository(name: string, concurrency: number, activeRuns: number): RepositoryResponse {
  return {
    id: repositoryId(name),
    forgeId: "github.com",
    forgeKind: "github",
    path: `acme/${name}`,
    url: `https://github.com/acme/${name}`,
    projectIds: [PROJECT],
    usage: "managed",
    connectionId: GITHUB_CONNECTION,
    activeRuns,
    settings: {
      concurrency,
      autoMerge: true,
      allowedAuthors: null,
      sensitivePaths: [],
      priorityLabels: [],
      allowedPaths: [],
      tooling: { kind: "default" },
    },
  };
}

export function makeTicket(
  repo: string,
  issue: number,
  title: string,
  fields: Partial<TicketResponse> = {},
): TicketResponse {
  return {
    id: ticketId(repo, issue),
    repositoryId: repositoryId(repo),
    issue,
    title,
    url: `https://github.com/acme/${repo}/issues/${issue}`,
    state: "queued",
    since: minutesAgo(30),
    pullRequest: null,
    attempts: { used: 0, limit: 4 },
    cost: { usd: 0, tokens: 0, unpricedRuns: 0, complete: true },
    profileName: null,
    budgetUsd: 10,
    activeRunId: null,
    readyAt: minutesAgo(45),
    priority: null,
    dependsOn: [],
    waitsOn: [],
    attention: null,
    blocks: [],
    branch: null,
    baseCommit: null,
    readyBy: "mara",
    ...fields,
  };
}

function pullRequest(
  repo: string,
  number: number,
  ci: "none" | "pending" | "green" | "red" = "green",
) {
  return {
    number,
    url: `https://github.com/acme/${repo}/pull/${number}`,
    state: "open" as const,
    ci,
    autoMerge: true,
  };
}

export function makeRun(
  id: string,
  ticket: string,
  fields: Partial<RunResponse> = {},
): RunResponse {
  return {
    id: runId(id),
    ticketId: ticket,
    repositoryId: repositoryId("api"),
    role: "author",
    model: "claude-sonnet",
    end: "finished",
    outcome: "done",
    resumed: false,
    cost: { usd: 1, tokens: 180000, unpricedRuns: 0, complete: true },
    startedAt: minutesAgo(60),
    endedAt: minutesAgo(45),
    baseCommit: "a1b2c3d4e5f6",
    session: "58c1e0f2",
    ...fields,
  };
}

function event(
  id: number,
  type: string,
  minutes: number,
  data: Record<string, unknown>,
  fields: Partial<EventResponse> = {},
): EventResponse {
  return {
    id: `0193b7f3-0000-7000-9000-${String(1000 + id).padStart(12, "0")}`,
    type: `tech.therealm.fournil.${type}`,
    source: "fournil",
    subject: "ticket",
    time: minutesAgo(minutes),
    correlationId: null,
    repositoryId: null,
    ticketId: null,
    runId: null,
    needsAttention: false,
    data,
    ...fields,
  };
}

export function sampleData(): FakeData {
  const webhook = ticketId("worker", 147);
  const paginate = ticketId("api", 144);
  const tickets: TicketResponse[] = [
    makeTicket("api", 153, "Audit log for refunds", { state: "spec-check" }),
    makeTicket("api", 151, "Export orders as CSV", { readyAt: minutesAgo(3 * 60) }),
    makeTicket("api", 138, "Invoice PDF export", {
      state: "blocked",
      since: minutesAgo(8 * 24 * 60),
      readyAt: minutesAgo(8 * 24 * 60),
      dependsOn: [webhook],
      waitsOn: [webhook],
      attention: {
        reason: "stuck",
        questions: [],
        detail: null,
        trigger: "spec_passed",
        since: minutesAgo(24 * 60),
        reminderAt: null,
      },
    }),
    makeTicket("api", 148, "Bulk import of orders", {
      state: "ci",
      attempts: { used: 2, limit: 3 },
      cost: { usd: 3.6, tokens: 1300000, unpricedRuns: 0, complete: true },
      budgetUsd: 3,
      profileName: "cheap",
      pullRequest: pullRequest("api", 211, "pending"),
    }),
    makeTicket("web", 152, "Dark mode toggle", {
      state: "needs-human",
      attention: {
        reason: "stopped",
        questions: [],
        detail: "Two profile labels, cheap and local: keep one.",
        trigger: "profile_labels_conflict",
        since: minutesAgo(3 * 60),
        reminderAt: null,
      },
    }),
    makeTicket("worker", 149, "Retry failed webhooks with backoff", {
      state: "blocked",
      since: minutesAgo(2 * 24 * 60),
      readyAt: minutesAgo(2 * 24 * 60),
      dependsOn: [webhook],
      waitsOn: [webhook],
    }),
    makeTicket("worker", 147, "Webhook delivery table", {
      state: "running",
      since: minutesAgo(14),
      attempts: { used: 2, limit: 4 },
      cost: { usd: 4.93, tokens: 887400, unpricedRuns: 0, complete: false },
      activeRunId: runId("7f3a2c"),
      pullRequest: pullRequest("worker", 212, "red"),
      blocks: [ticketId("worker", 149)],
      branch: "fournil/147",
      baseCommit: "a1b2c3d4e5f6",
    }),
    makeTicket("api", 144, "Paginate /orders", {
      state: "running",
      since: minutesAgo(18),
      attempts: { used: 1, limit: 4 },
      cost: { usd: null, tokens: 410000, unpricedRuns: 1, complete: false },
      profileName: "local",
      budgetUsd: null,
      activeRunId: runId("2c9e41"),
    }),
    makeTicket("api", 141, "Rate-limit login attempts", {
      state: "review",
      pullRequest: pullRequest("api", 208),
    }),
    makeTicket("web", 146, "Refund button on the order page", {
      state: "ci",
      pullRequest: pullRequest("web", 210, "pending"),
    }),
    makeTicket("api", 145, "Currency per customer", {
      state: "waiting-user",
      since: minutesAgo(120),
      attention: {
        reason: "questions",
        questions: [
          "Which currency applies when a customer has none set: the shop's, or the one of their last order?",
          "Do existing orders keep their currency, or are they converted?",
        ],
        detail: null,
        trigger: "spec_questions",
        since: minutesAgo(120),
        reminderAt: new Date(NOW + 4 * 3_600_000).toISOString(),
      },
    }),
    makeTicket("api", 139, "Move sessions to their own table", {
      state: "needs-human",
      attempts: { used: 3, limit: 4 },
      cost: { usd: 10, tokens: 1800000, unpricedRuns: 0, complete: true },
      pullRequest: pullRequest("api", 199, "red"),
      attention: {
        reason: "stopped",
        questions: [],
        detail: "Budget spent: $10.00 of $10.00",
        trigger: "budget_spent",
        since: minutesAgo(17 * 60),
        reminderAt: null,
      },
    }),
    makeTicket("web", 140, "Order history filters", {
      state: "awaiting-merge",
      pullRequest: pullRequest("web", 203),
      attention: {
        reason: "to_merge",
        questions: [],
        detail: null,
        trigger: "approved",
        since: minutesAgo(40),
        reminderAt: null,
      },
    }),
    makeTicket("worker", 142, "Idempotency keys on payouts", {
      state: "merged",
      since: minutesAgo(60),
      attempts: { used: 1, limit: 4 },
      cost: { usd: 3.2, tokens: 576000, unpricedRuns: 0, complete: true },
      pullRequest: { ...pullRequest("worker", 206), state: "merged" },
    }),
    makeTicket("web", 131, "Gift cards", {
      state: "closed",
      since: minutesAgo(5 * 24 * 60),
      attempts: { used: 1, limit: 4 },
      cost: { usd: 2.4, tokens: 432000, unpricedRuns: 2, complete: true },
    }),
    makeTicket("api", 132, "Rate limit headers", {
      state: "merged",
      since: minutesAgo(4 * 24 * 60),
      attempts: { used: 2, limit: 4 },
      cost: { usd: 14.75, tokens: 2655000, unpricedRuns: 0, complete: true },
      pullRequest: { ...pullRequest("api", 195), state: "merged" },
    }),
  ];

  const runs: RunResponse[] = [
    makeRun("7f3a2c", webhook, {
      repositoryId: repositoryId("worker"),
      end: null,
      outcome: null,
      resumed: true,
      cost: { usd: 2.31, tokens: 415800, unpricedRuns: 0, complete: false },
      startedAt: minutesAgo(14),
      endedAt: null,
    }),
    makeRun("b71f90", webhook, {
      repositoryId: repositoryId("worker"),
      cost: { usd: 2.56, tokens: 460800, unpricedRuns: 0, complete: true },
      startedAt: minutesAgo(52),
      endedAt: minutesAgo(33),
    }),
    makeRun("2c9e41", paginate, {
      end: null,
      outcome: null,
      cost: { usd: 0.92, tokens: 165600, unpricedRuns: 0, complete: false },
      startedAt: minutesAgo(18),
      endedAt: null,
    }),
    makeRun("33ac5e", ticketId("api", 141), {
      role: "reviewer",
      outcome: "request_changes",
      cost: { usd: 0.38, tokens: 68400, unpricedRuns: 0, complete: true },
      startedAt: minutesAgo(25),
      endedAt: minutesAgo(22),
    }),
  ];

  const transcripts: Record<string, TranscriptEntryResponse[]> = {
    [runId("7f3a2c")]: [
      {
        index: 0,
        kind: "input",
        tool: null,
        text: "CI failed on pull request #212.",
        detail: null,
        at: minutesAgo(14),
      },
      {
        index: 1,
        kind: "agent",
        tool: null,
        text: "The retry count is read before the failed attempt is stored. Checking the store.",
        detail: null,
        at: minutesAgo(13),
      },
      {
        index: 2,
        kind: "tool_call",
        tool: "Read",
        text: "src/deliveries/store.rs",
        detail: '{"file_path":"src/deliveries/store.rs"}',
        at: minutesAgo(12),
      },
    ],
  };

  const messages: MessageResponse[] = [
    {
      id: "message-2",
      projectIds: [PROJECT],
      ticketId: paginate,
      repositoryId: repositoryId("api"),
      runId: runId("2c9e41"),
      role: "author",
      text: "GET /orders: page size defaults to 20, capped at 100.",
      postedAt: minutesAgo(10),
      reads: [
        {
          ticketId: webhook,
          repositoryId: repositoryId("worker"),
          runId: runId("7f3a2c"),
          role: "author",
          readAt: minutesAgo(4),
        },
      ],
    },
    {
      id: "message-1",
      projectIds: [PROJECT],
      ticketId: webhook,
      repositoryId: repositoryId("worker"),
      runId: runId("7f3a2c"),
      role: "author",
      text: "deliveries.attempts now counts the first failure.",
      postedAt: minutesAgo(3),
      reads: [],
    },
  ];

  const events: EventResponse[] = [
    event(
      3,
      "message.posted",
      3,
      { text: "deliveries.attempts now counts the first failure." },
      { ticketId: webhook, runId: runId("7f3a2c"), repositoryId: repositoryId("worker") },
    ),
    event(
      2,
      "run.started",
      14,
      { role: "author", resumedSession: "58c1e0f2" },
      { ticketId: webhook, runId: runId("7f3a2c"), repositoryId: repositoryId("worker") },
    ),
    event(
      1,
      "pull_request.opened",
      33,
      { pullRequest: 212, url: "https://github.com/acme/worker/pull/212" },
      { ticketId: webhook, runId: runId("b71f90"), repositoryId: repositoryId("worker") },
    ),
    event(
      0,
      "ticket.escalated",
      17 * 60,
      { reason: "Budget spent: $10.00 of $10.00" },
      { ticketId: ticketId("api", 139), repositoryId: repositoryId("api"), needsAttention: true },
    ),
  ];

  return {
    workspaces: [
      { id: ACME, slug: "acme", name: "Acme", role: "owner", createdAt: minutesAgo(60 * 24 * 60) },
      {
        id: LABS,
        slug: "labs",
        name: "Acme Labs",
        role: "viewer",
        createdAt: minutesAgo(9 * 24 * 60),
      },
    ],
    joinable: [
      {
        id: "0193c4e2-0000-7000-8000-0000000000f3",
        slug: "partners",
        name: "Partners",
        role: "member",
        createdAt: minutesAgo(90 * 24 * 60),
      },
    ],
    renamed: { "acme-old": "acme" },
    forgeConnections: {
      [ACME]: [
        {
          id: GITHUB_CONNECTION,
          name: "github",
          kind: "githubToken",
          url: "https://github.com",
          account: "acme-bot",
          scopes: [],
          expiresAt: minutesAgo(-200 * 24 * 60),
          expiresWithinDays: null,
          checkedAt: minutesAgo(20),
          listedAt: minutesAgo(4),
          unusableReason: null,
          switchableRepositories: 0,
          creatorId: MARA.id,
          createdAt: minutesAgo(30 * 24 * 60),
          updatedAt: minutesAgo(30 * 24 * 60),
        },
        {
          id: "0193c4e2-0000-7000-8000-0000000000c2",
          name: "corp-gitlab",
          kind: "gitlabToken",
          url: "https://gitlab.acme.example",
          account: "project_7_bot",
          scopes: ["api"],
          expiresAt: minutesAgo(-2 * 24 * 60),
          expiresWithinDays: 3,
          checkedAt: minutesAgo(40),
          listedAt: minutesAgo(6),
          unusableReason: null,
          switchableRepositories: 0,
          creatorId: MARA.id,
          createdAt: minutesAgo(60 * 24 * 60),
          updatedAt: minutesAgo(60 * 24 * 60),
        },
      ],
    },
    modelProviders: {
      [ACME]: [
        {
          id: ANTHROPIC_PROVIDER,
          name: "anthropic",
          kind: "anthropicApiKey",
          baseUrl: null,
          credentialStored: true,
          models: [],
          creatorId: MARA.id,
          createdAt: minutesAgo(20 * 24 * 60),
          updatedAt: minutesAgo(20 * 24 * 60),
        },
        {
          id: LOCAL_PROVIDER,
          name: "acme-llm",
          kind: "openaiCompatible",
          baseUrl: "https://llm.acme.example/v1",
          credentialStored: false,
          models: [{ id: "qwen3-coder-30b", inputUsdPerMtok: null, outputUsdPerMtok: null }],
          creatorId: MARA.id,
          createdAt: minutesAgo(10 * 24 * 60),
          updatedAt: minutesAgo(10 * 24 * 60),
        },
      ],
    },
    anthropicModels: [
      { id: "claude-haiku-5-5", inputUsdPerMtok: 0.1, outputUsdPerMtok: 0.5 },
      { id: "claude-opus-5-5", inputUsdPerMtok: 4, outputUsdPerMtok: 20 },
      { id: "claude-sonnet-5-5", inputUsdPerMtok: 2, outputUsdPerMtok: 10 },
    ],
    defaults: {
      [ACME]: {
        models: {
          specCheck: anthropic("claude-haiku-5-5"),
          author: anthropic("claude-opus-5-5"),
          reviewer: anthropic("claude-opus-5-5"),
        },
        attempts: 4,
        budget: { id: STANDARD_BUDGET, name: "standard", perTicketUsd: 10, perDayUsd: 80 },
        updatedAt: minutesAgo(5 * 24 * 60),
      },
    },
    budgets: {
      [ACME]: [
        {
          id: STANDARD_BUDGET,
          name: "standard",
          perTicketUsd: 10,
          perDayUsd: 80,
          spentToday: { usd: 12.5, tokens: 900_000, unpricedRuns: 0, complete: true },
          usedByDefaults: true,
          profileNames: [],
          createdAt: minutesAgo(9 * 24 * 60),
          updatedAt: minutesAgo(9 * 24 * 60),
        },
        {
          id: SMALL_BUDGET,
          name: "small",
          perTicketUsd: 3,
          perDayUsd: null,
          spentToday: { usd: 0, tokens: 0, unpricedRuns: 0, complete: true },
          usedByDefaults: false,
          profileNames: ["cheap"],
          createdAt: minutesAgo(9 * 24 * 60),
          updatedAt: minutesAgo(9 * 24 * 60),
        },
      ],
    },
    profiles: {
      [ACME]: [
        {
          name: "cheap",
          label: "fournil::profile::cheap",
          models: { author: anthropic("claude-haiku-5-5") },
          attempts: 3,
          budget: { id: SMALL_BUDGET, name: "small", perTicketUsd: 3, perDayUsd: null },
          createdAt: minutesAgo(9 * 24 * 60),
          updatedAt: minutesAgo(9 * 24 * 60),
        },
        {
          name: "local",
          label: "fournil::profile::local",
          models: {
            specCheck: {
              providerId: LOCAL_PROVIDER,
              providerName: "acme-llm",
              model: "qwen3-coder-30b",
            },
            author: {
              providerId: LOCAL_PROVIDER,
              providerName: "acme-llm",
              model: "qwen3-coder-30b",
            },
          },
          attempts: 4,
          budget: null,
          createdAt: minutesAgo(9 * 24 * 60),
          updatedAt: minutesAgo(9 * 24 * 60),
        },
      ],
    },
    members: {
      [ACME]: [
        member(MARA.id, MARA.email, "owner", { providers: ["GitHub"] }),
        member("0193c4e2-0000-7000-8000-000000000004", "lin@acme.example", "admin"),
        member("0193c4e2-0000-7000-8000-000000000005", "sam@acme.example", "member", {
          password: false,
          providers: ["SSO"],
        }),
        member("0193c4e2-0000-7000-8000-000000000006", "jo@acme.example", "viewer"),
      ],
      [LABS]: [
        member("0193c4e2-0000-7000-8000-000000000004", "lin@acme.example", "owner"),
        member(MARA.id, MARA.email, "viewer", { providers: ["GitHub"] }),
      ],
    },
    memberInvitations: {
      [ACME]: [
        {
          id: "0193c4e2-0000-7000-8000-0000000000d1",
          email: "dev@acme.example",
          role: "member",
          creatorId: "0193c4e2-0000-7000-8000-000000000004",
          createdAt: minutesAgo(24 * 60),
          expiresAt: minutesAgo(-6 * 24 * 60),
          usedAt: null,
          userId: null,
        },
        {
          id: "0193c4e2-0000-7000-8000-0000000000d2",
          email: "ops@acme.example",
          role: "viewer",
          creatorId: MARA.id,
          createdAt: minutesAgo(3 * 24 * 60),
          expiresAt: minutesAgo(-4 * 24 * 60),
          usedAt: minutesAgo(2 * 24 * 60),
          userId: "0193c4e2-0000-7000-8000-000000000006",
        },
      ],
      [LABS]: [],
    },
    reachable: {
      "github.com": [
        ...["api", "billing", "infra", "web", "worker"].map((name) => ({
          path: `acme/${name}`,
          administered: true,
        })),
        { path: "acme/handbook", administered: false },
      ],
      "gitlab.acme.example": [{ path: "platform/charts", administered: true }],
    },
    holders: {
      [repositoryId("api")]: ACME,
      [repositoryId("web")]: ACME,
      [repositoryId("worker")]: ACME,
      [repositoryId("billing")]: LABS,
    },
    contexts: {},
    session: {
      user: MARA,
      providers: [
        { id: "github", kind: "github", name: "GitHub", loginUrl: "/auth/github/login" },
        { id: "sso", kind: "oidc", name: "SSO", loginUrl: "/auth/sso/login" },
      ],
    },
    users: [
      {
        id: "0193c4e2-0000-7000-8000-000000000001",
        email: "root@acme.example",
        instanceRole: "super_admin",
        active: true,
        hasPassword: true,
        identities: [],
      },
      MARA,
      {
        id: "0193c4e2-0000-7000-8000-000000000003",
        email: "jo@acme.example",
        instanceRole: null,
        active: false,
        hasPassword: true,
        identities: [],
      },
    ],
    defaultQuotas: { concurrentRuns: 10, runMinutes: 240 },
    quotaExceptions: [
      { userId: "0193c4e2-0000-7000-8000-000000000003", concurrentRuns: 2, runMinutes: null },
    ],
    tokens: [
      {
        id: "0193c4e2-7b5a-7c3e-9f1d-2a4b6c8d0e1f",
        name: "ci",
        workspaceId: ACME,
        createsTickets: false,
        createdAt: minutesAgo(9 * 24 * 60),
        expiresAt: minutesAgo(-21 * 24 * 60),
        lastUsedAt: minutesAgo(12),
      },
    ],
    invitations: [
      {
        id: "0193c4e2-0000-7000-8000-0000000000a1",
        creatorId: MARA.id,
        createdAt: minutesAgo(2 * 24 * 60),
        expiresAt: minutesAgo(-5 * 24 * 60),
      },
    ],
    sensitivePaths: {
      paths: [".github/workflows/**", "**/CODEOWNERS", "**/CLAUDE.md", "mise.toml", "infra/**"],
      instancePaths: [
        ".github/workflows/**",
        "**/CODEOWNERS",
        "**/CLAUDE.md",
        "mise.toml",
        "mise.lock",
      ],
    },
    webhooks: [
      {
        id: "0193c4e2-0000-7000-8000-0000000000d1",
        name: "team",
        kind: "slack",
        failure: null,
        creatorId: MARA.id,
        createdAt: minutesAgo(30 * 24 * 60),
        updatedAt: minutesAgo(30 * 24 * 60),
      },
      {
        id: "0193c4e2-0000-7000-8000-0000000000d2",
        name: "on call",
        kind: "teams",
        failure: "the chat no longer knows this webhook: it was revoked or deleted",
        creatorId: MARA.id,
        createdAt: minutesAgo(20 * 24 * 60),
        updatedAt: minutesAgo(20 * 24 * 60),
      },
    ],
    projects: [
      {
        id: PROJECT,
        name: "shop",
        isDefault: true,
        repositories: 3,
        defaultModels: true,
        budgets: {
          attempts: 4,
          perTicketUsd: 10,
          perDayUsd: 50,
        },
      },
    ],
    repositories: [repository("api", 3, 1), repository("web", 2, 0), repository("worker", 2, 1)],
    tickets,
    runs,
    transcripts,
    messages,
    events,
  };
}

/** The sample data with a second project, `Payments`, which holds `acme/worker` alone. */
export function sampleDataWithPayments(): FakeData {
  const data = sampleData();
  const [shop] = data.projects;
  if (shop) data.projects.push({ ...shop, id: PAYMENTS, name: "Payments", isDefault: false });
  for (const repository of data.repositories) {
    if (repository.id === repositoryId("worker")) repository.projectIds = [PAYMENTS];
  }
  return data;
}

/** The sample data, its first workspace, `acme`, seen with `role`. */
export function sampleDataAs(role: WorkspaceRole): FakeData {
  const data = sampleData();
  data.workspaces = data.workspaces.map((workspace) =>
    workspace.id === ACME ? { ...workspace, role } : workspace,
  );
  data.members[ACME] = (data.members[ACME] ?? []).map((member) =>
    member.userId === MARA.id ? { ...member, role } : member,
  );
  return data;
}
