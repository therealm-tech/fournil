import type { CostResponse } from "../api/types";
import { bareUsd, usd } from "../format";

function Partial() {
  return (
    <span
      className="partial"
      title="A run is still going, or ended before its engine said what it spent"
    >
      partial
    </span>
  );
}

/** An estimated cost, marked partial when a run it counts did not report all it spent. */
export function Cost({ cost, bare = false }: { cost: CostResponse; bare?: boolean }) {
  return (
    <span className="num">
      {bare ? bareUsd(cost.usd) : usd(cost.usd)}
      {!cost.complete && <Partial />}
    </span>
  );
}
