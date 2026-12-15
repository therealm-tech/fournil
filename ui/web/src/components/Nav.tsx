import { useQueryClient } from "@tanstack/react-query";
import { Link, useLocation } from "react-router";
import { deleteSession } from "../api/client";
import { useReleases, useRunCount, useSession, useTicketCount } from "../api/queries";
import { useUpdates } from "../api/updates";
import { useNow } from "../clock";
import { useFilters } from "../filters";
import { ago } from "../format";
import { useProject } from "../project";
import { ICONS, type IconName } from "./icons";
import { Logo } from "./logo";

type Counter = "attention" | "liveRuns";

interface Item {
  label: string;
  path: string;
  icon: IconName;
  matches: readonly string[];
  counter?: Counter;
}

const ITEMS: readonly Item[] = [
  { label: "Board", path: "/", icon: "board", matches: ["/tickets/", "/projects/"] },
  { label: "Live flow", path: "/flow", icon: "flow", matches: [] },
  {
    label: "Needs a person",
    path: "/attention",
    icon: "person",
    matches: [],
    counter: "attention",
  },
  { label: "Runs", path: "/runs", icon: "runs", matches: ["/runs/"], counter: "liveRuns" },
  { label: "Messages", path: "/messages", icon: "messages", matches: [] },
  { label: "History", path: "/history", icon: "history", matches: [] },
  { label: "Releases", path: "/releases", icon: "releases", matches: [] },
];

function useCounters(projectName: string | undefined): Record<Counter, number | undefined> {
  const enabled = projectName !== undefined;
  const { data: tickets } = useTicketCount({ projectName, attention: true }, enabled);
  const { data: releases } = useReleases({ projectName, state: "awaiting_merge" }, enabled);
  const { data: liveRuns } = useRunCount({ projectName, active: true }, enabled);
  const attention =
    tickets === undefined || releases === undefined ? undefined : tickets + releases.length;
  return { attention, liveRuns };
}

function Badge({ counter, count }: { counter: Counter; count: number | undefined }) {
  if (count === undefined || count === 0) return null;
  return counter === "attention" ? (
    <span className="badge alert">{count}</span>
  ) : (
    <span className="badge ember">{count}&nbsp;live</span>
  );
}

function Freshness() {
  const { connected, indexedAt } = useUpdates();
  const now = useNow();
  const label = indexedAt ? `Updated ${ago(indexedAt.toISOString(), now)}` : "Not updated yet";
  return (
    <span className="freshness">
      <span aria-hidden="true" className={`dot ${connected ? "live" : ""}`} />
      {connected ? label : "Offline"}
    </span>
  );
}

function Identity() {
  const { data: session } = useSession();
  const queryClient = useQueryClient();
  if (session === undefined || session.auth === "none" || session.identities.length === 0) {
    return null;
  }
  const logOut = async () => {
    await deleteSession();
    await queryClient.invalidateQueries();
  };
  return (
    <div className="identity">
      <span className="row">
        {session.identities.map((identity) => (
          <span key={identity.forgeId} title={identity.forgeId}>
            @{identity.login ?? identity.accountId}
          </span>
        ))}
      </span>
      <span className="row">
        {session.canCreateTokens ? <Link to="/tokens">API tokens</Link> : null}
        <button type="button" className="link-button" onClick={logOut}>
          Log out
        </button>
      </span>
    </div>
  );
}

export function Nav() {
  const { pathname } = useLocation();
  const { get } = useFilters();
  const { project } = useProject();
  const counters = useCounters(project?.name);
  const chosen = get("project");
  const isActive = (item: Item) =>
    pathname === item.path || item.matches.some((prefix) => pathname.startsWith(prefix));
  const to = (path: string) => (chosen ? `${path}?project=${encodeURIComponent(chosen)}` : path);

  return (
    <aside className="side">
      <Link to={to("/")} className="brand">
        <Logo />
        Fournil {project ? <span className="project-tag">{project.name}</span> : null}
      </Link>
      <nav aria-label="Main" className="nav-list">
        {ITEMS.map((item) => (
          <Link
            key={item.path}
            to={to(item.path)}
            className="nav-link"
            aria-current={isActive(item) ? "page" : undefined}
          >
            {ICONS[item.icon]}
            {item.label}{" "}
            {item.counter ? <Badge counter={item.counter} count={counters[item.counter]} /> : null}
          </Link>
        ))}
      </nav>
      <div className="side-foot">
        <Freshness />
        <Identity />
      </div>
    </aside>
  );
}
