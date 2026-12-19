import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { Cost } from "./cost";

describe("Cost", () => {
  it("shows the cost of a run with no price as n/a beside its tokens", () => {
    render(<Cost cost={{ usd: null, tokens: 42_000, unpricedRuns: 1, complete: true }} />);

    const shown = screen.getByText(/tokens/).parentElement;

    expect(shown).toHaveTextContent("n/a · 42K tokens");
  });

  it("shows the dollars of the priced runs and n/a for the others, never adding tokens", () => {
    render(<Cost cost={{ usd: 1.5, tokens: 84_000, unpricedRuns: 1, complete: true }} />);

    const shown = screen.getByText(/tokens/).parentElement;

    expect(shown).toHaveTextContent("$1.50 + n/a · 84K tokens");
  });
});
