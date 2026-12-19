import type { AmountResponse, CostResponse, UnitResponse } from "./api/types";

/** Nothing spent yet. */
export const NO_COST: CostResponse = { usd: 0, tokens: 0, unpricedRuns: 0, complete: true };

/** Several costs together: their dollars and their tokens, each added up apart. */
export function sumCosts(costs: CostResponse[]): CostResponse {
  const priced = costs.filter((cost) => cost.usd !== null && cost.usd !== undefined);
  return {
    usd:
      costs.length > 0 && priced.length === 0
        ? null
        : priced.reduce((sum, cost) => sum + (cost.usd ?? 0), 0),
    tokens: costs.reduce((sum, cost) => sum + cost.tokens, 0),
    unpricedRuns: costs.reduce((sum, cost) => sum + cost.unpricedRuns, 0),
    complete: costs.every((cost) => cost.complete),
  };
}

export function unitOf(amount: AmountResponse): UnitResponse {
  return "usd" in amount ? "usd" : "tokens";
}

export function value(amount: AmountResponse): number {
  return "usd" in amount ? amount.usd : amount.tokens;
}

/** What `cost` spent in `unit`, `undefined` in dollars when a run it counts has no price. */
export function spentIn(cost: CostResponse, unit: UnitResponse): number | undefined {
  if (unit === "tokens") return cost.tokens;
  return cost.unpricedRuns > 0 ? undefined : (cost.usd ?? 0);
}

/** How much of `limit` the cost spent, `undefined` when the limit's unit cannot count it. */
export function share(cost: CostResponse, limit: AmountResponse): number | undefined {
  const spent = spentIn(cost, unitOf(limit));
  const total = value(limit);
  return spent === undefined || total <= 0 ? undefined : spent / total;
}

/** Whether nothing was spent at all. */
export function isNothing(cost: CostResponse): boolean {
  return cost.tokens === 0 && cost.unpricedRuns === 0 && !cost.usd;
}
