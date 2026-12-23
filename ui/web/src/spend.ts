import type { CostResponse } from "./api/types";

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

/** How much of `limitUsd` the cost spent, `undefined` when a run it counts has no price. */
export function share(cost: CostResponse, limitUsd: number): number | undefined {
  if (cost.unpricedRuns > 0 || limitUsd <= 0) return undefined;
  return (cost.usd ?? 0) / limitUsd;
}

/** Whether nothing was spent at all. */
export function isNothing(cost: CostResponse): boolean {
  return cost.tokens === 0 && cost.unpricedRuns === 0 && !cost.usd;
}
