import type { CostResponse, TicketSummaryResponse } from "../api/types";
import { bareUsd, plural, tokens, usd } from "../format";
import { share } from "../spend";
import { Meter } from "./tile";

export function Partial() {
  return (
    <span
      className="partial"
      title="A run is still going, or ended before its engine said what it spent"
    >
      partial
    </span>
  );
}

function NoPrice() {
  return (
    <abbr className="meta" title="A model with no price: its runs count in tokens only">
      n/a
    </abbr>
  );
}

/** The dollars of the runs with a price, `n/a` for those without. */
function Dollars({ cost, bare }: { cost: CostResponse; bare: boolean }) {
  if (cost.usd === null || cost.usd === undefined) return <NoPrice />;
  const dollars = bare ? bareUsd(cost.usd) : usd(cost.usd);
  if (cost.unpricedRuns === 0) return <>{dollars}</>;
  return (
    <>
      {dollars} + <NoPrice />
    </>
  );
}

/**
 * An estimated cost, its dollars beside its tokens and never added to them, marked partial when
 * a run it counts did not report all it spent.
 */
export function Cost({ cost, bare = false }: { cost: CostResponse; bare?: boolean }) {
  return (
    <span className="num">
      <Dollars cost={cost} bare={bare} />
      {cost.tokens > 0 && <span className="meta"> · {tokens(cost.tokens)}</span>}
      {!cost.complete && <Partial />}
    </span>
  );
}

/** How much of its budget a ticket spent, as a bar; none without a limit or a price. */
export function BudgetBar({
  cost,
  limitUsd,
}: {
  cost: CostResponse;
  limitUsd: number | null | undefined;
}) {
  if (limitUsd === null || limitUsd === undefined) return null;
  const ratio = share(cost, limitUsd);
  if (ratio === undefined) return null;
  return <Meter ratio={ratio} tone={ratio >= 1 ? "alert" : "ember"} size="s" />;
}

/** "$3" or "$2.50": a limit, without the cents nobody set. */
export function limit(usdValue: number): string {
  return usd(usdValue).replace(/\.00$/, "");
}

/** What a ticket spent, against its budget when it has one. */
export function Spent({ ticket }: { ticket: TicketSummaryResponse }) {
  const { cost, budgetUsd } = ticket;
  const priced = cost.usd !== null && cost.usd !== undefined;
  const ratio = budgetUsd === null || budgetUsd === undefined ? undefined : share(cost, budgetUsd);
  return (
    <div className="stack">
      <span className="num">
        {!priced ? tokens(cost.tokens) : cost.usd === 0 ? "$0" : usd(cost.usd ?? 0)}
        {priced && budgetUsd ? <span className="meta"> of {limit(budgetUsd)}</span> : null}
        {!cost.complete && <Partial />}
      </span>
      {ratio !== undefined && (
        <Meter ratio={ratio} tone={ratio >= 1 ? "alert" : "ember"} size="s" />
      )}
      {!priced ? (
        <span className="meta">no price</span>
      ) : cost.unpricedRuns > 0 ? (
        <span className="meta">+ {plural(cost.unpricedRuns, "run")} without a price</span>
      ) : ratio === undefined && cost.tokens > 0 ? (
        <span className="meta num">{tokens(cost.tokens)}</span>
      ) : null}
    </div>
  );
}
