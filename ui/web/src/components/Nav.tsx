import { useQueryClient } from "@tanstack/react-query";
import { Link, useLocation } from "react-router";
import { deleteSession } from "../api/client";
import { useSession } from "../api/queries";
import { useUpdates } from "../api/updates";
import { useNow } from "../clock";
import { useFilters } from "../filters";
import { ago } from "../format";
import { Logo } from "./logo";

const TABS = [
  { label: "Board", path: "/", matches: ["/tickets/", "/projects/"] },
  { label: "Live flow", path: "/flow", matches: [] },
  { label: "Needs a person", path: "/attention", matches: [] },
  { label: "Runs", path: "/runs", matches: ["/runs/"] },
  { label: "Messages", path: "/messages", matches: [] },
  { label: "History", path: "/history", matches: [] },
  { label: "Releases", path: "/releases", matches: [] },
] as const;

function Freshness() {
  const { connected, indexedAt } = useUpdates();
  const now = useNow();
  const label = indexedAt ? `Updated ${ago(indexedAt.toISOString(), now)}` : "Not updated yet";
  return (
    <span className="row">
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
    <span className="row">
      {session.identities.map((identity) => (
        <span key={identity.forgeId} title={identity.forgeId}>
          @{identity.login ?? identity.accountId}
        </span>
      ))}
      {session.canCreateTokens ? <Link to="/tokens">API tokens</Link> : null}
      <button type="button" className="link-button" onClick={logOut}>
        Log out
      </button>
    </span>
  );
}

export function Nav() {
  const { pathname } = useLocation();
  const { get } = useFilters();
  const project = get("project");
  const isActive = (tab: (typeof TABS)[number]) =>
    pathname === tab.path || tab.matches.some((prefix) => pathname.startsWith(prefix));
  const to = (path: string) => (project ? `${path}?project=${encodeURIComponent(project)}` : path);

  return (
    <header className="nav">
      <Link to={to("/")} className="brand">
        <Logo />
        Fournil
      </Link>
      <nav aria-label="Main" className="tabs">
        {TABS.map((tab) => (
          <Link
            key={tab.path}
            to={to(tab.path)}
            className="tab"
            aria-current={isActive(tab) ? "page" : undefined}
          >
            {tab.label}
          </Link>
        ))}
      </nav>
      <div className="status">
        <Freshness />
        <Identity />
      </div>
    </header>
  );
}
