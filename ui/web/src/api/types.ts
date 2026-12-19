import type { z } from "zod";
import type * as schemas from "./generated/zod.gen";

export type SessionResponse = z.infer<typeof schemas.zSessionResponse>;
export type ForgeResponse = z.infer<typeof schemas.zForgeResponse>;
export type ProjectResponse = z.infer<typeof schemas.zProjectResponse>;
export type RepositoryResponse = z.infer<typeof schemas.zRepositoryResponse>;
export type MilestoneResponse = z.infer<typeof schemas.zMilestoneResponse>;
export type TicketSummaryResponse = z.infer<typeof schemas.zTicketSummaryResponse>;
export type TicketResponse = z.infer<typeof schemas.zTicketResponse>;
export type TicketStateResponse = z.infer<typeof schemas.zTicketStateResponse>;
export type AttentionReason = z.infer<typeof schemas.zAttentionReason>;
export type RunSummaryResponse = z.infer<typeof schemas.zRunSummaryResponse>;
export type RunResponse = z.infer<typeof schemas.zRunResponse>;
export type RoleResponse = z.infer<typeof schemas.zRoleResponse>;
export type TranscriptEntryResponse = z.infer<typeof schemas.zTranscriptEntryResponse>;
export type MessageResponse = z.infer<typeof schemas.zMessageResponse>;
export type MessageReadResponse = z.infer<typeof schemas.zMessageReadResponse>;
export type MessageDirection = z.infer<typeof schemas.zMessageDirection>;
export type EventResponse = z.infer<typeof schemas.zEventResponse>;
export type CostResponse = z.infer<typeof schemas.zCostResponse>;
export type AmountResponse = z.infer<typeof schemas.zAmountResponse>;
export type UnitResponse = z.infer<typeof schemas.zUnitResponse>;
export type CostGroupResponse = z.infer<typeof schemas.zCostGroupResponse>;
export type ReleaseResponse = z.infer<typeof schemas.zReleaseResponse>;
export type ReleaseStateResponse = z.infer<typeof schemas.zReleaseStateResponse>;
export type ReleaseCheckResponse = z.infer<typeof schemas.zReleaseCheckResponse>;
export type MilestoneRepositoryResponse = z.infer<typeof schemas.zMilestoneRepositoryResponse>;
export type ProblemResponse = z.infer<typeof schemas.zProblemResponse>;
export type UpdateResponse = z.infer<typeof schemas.zUpdateResponse>;
export type TokenResponse = z.infer<typeof schemas.zTokenResponse>;
export type CreateTokenRequest = z.input<typeof schemas.zCreateTokenRequest>;

export type TicketsQuery = z.input<typeof schemas.zGetApiV1TicketsQuery>;
export type RunsQuery = z.input<typeof schemas.zGetApiV1RunsQuery>;
export type MessagesQuery = z.input<typeof schemas.zGetApiV1MessagesQuery>;
export type EventsQuery = z.input<typeof schemas.zGetApiV1EventsQuery>;
export type CostsQuery = z.input<typeof schemas.zGetApiV1CostsQuery>;
export type ReleasesQuery = z.input<typeof schemas.zGetApiV1ReleasesQuery>;

/** One page of any collection. */
export type Page<Item> = Omit<z.infer<typeof schemas.zPage>, "items"> & { items: Item[] };
