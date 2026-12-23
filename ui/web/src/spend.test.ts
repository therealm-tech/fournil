import { describe, expect, it } from "vitest";
import type { CostResponse } from "./api/types";
import { share, sumCosts } from "./spend";

function cost(fields: Partial<CostResponse>): CostResponse {
  return { usd: 0, tokens: 0, unpricedRuns: 0, complete: true, ...fields };
}

describe("spend", () => {
  it("adds up dollars and tokens apart, leaving the runs with no price out of the dollars", () => {
    const costs = [
      cost({ usd: 1.5, tokens: 1000 }),
      cost({ usd: null, tokens: 500, unpricedRuns: 1 }),
    ];

    const total = sumCosts(costs);

    expect(total).toEqual(cost({ usd: 1.5, tokens: 1500, unpricedRuns: 1 }));
  });

  it("has no dollars when none of the costs has a price", () => {
    const costs = [cost({ usd: null, tokens: 500, unpricedRuns: 1 })];

    const total = sumCosts(costs);

    expect(total.usd).toBeNull();
  });

  it("measures no share of a budget for a cost with a run that has no price", () => {
    const mixed = cost({ usd: 1, tokens: 1500, unpricedRuns: 1 });

    const ratio = share(mixed, 10);

    expect(ratio).toBeUndefined();
  });

  it("measures a cost against a budget", () => {
    const spent = cost({ usd: 4, tokens: 500_000 });

    const ratio = share(spent, 10);

    expect(ratio).toBe(0.4);
  });
});
