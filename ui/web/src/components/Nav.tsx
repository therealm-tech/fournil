import { useId } from "react";
import { Link, useLocation } from "react-router";
import { useLogOut } from "../api/accounts";
import { useRunCount, useSession, useTicketCount } from "../api/queries";
import type { WorkspaceResponse } from "../api/types";
import { useUpdates } from "../api/updates";
import { useWorkspaces } from "../api/workspaces";
import { useNow } from "../clock";
import { useFilters } from "../filters";
import { ago } from "../format";
import { useProject } from "../project";
import { managesWorkspace, readsTranscripts } from "../roles";
import { NEW_WORKSPACE, useOptionalWorkspace, WorkspaceLink, workspaceHome } from "../workspace";
import { Chevron, ICONS, type IconName } from "./icons";
import { Logo } from "./logo";

type Counter = "attention" | "liveRuns";
type Counters = Record<Counter, number | undefined>;

interface Item {
  label: string;
  path: string;
  icon: IconName;
  matches: readonly string[];
  counter?: Counter;
  /** Hidden from viewers, who do not read broker messages. */
  freeText?: boolean;
  /** In the workspace section, shown to members and viewers too. */
  everyone?: boolean;
  /** Hidden while the workspace has one project. */
  severalProjects?: boolean;
}

const ITEMS: readonly Item[] = [
  { label: "Board", path: "/", icon: "board", matches: [] },
  { label: "Tickets", path: "/tickets", icon: "tickets", matches: ["/tickets/"] },
  { label: "Live flow", path: "/flow", icon: "flow", matches: [] },
  {
    label: "Needs a person",
    path: "/attention",
    icon: "person",
    matches: [],
    counter: "attention",
  },
  { label: "Runs", path: "/runs", icon: "runs", matches: ["/runs/"], counter: "liveRuns" },
  { label: "Messages", path: "/messages", icon: "messages", matches: [], freeText: true },
  { label: "History", path: "/history", icon: "history", matches: [] },
];

const SETTINGS: readonly Item[] = [
  { label: "Members", path: "/members", icon: "members", matches: [] },
  { label: "Repositories", path: "/repositories", icon: "repositories", matches: [] },
  { label: "Projects", path: "/projects", icon: "projects", matches: [], severalProjects: true },
  { label: "Forge connections", path: "/connections", icon: "connections", matches: [] },
  { label: "Model providers", path: "/providers", icon: "providers", matches: [] },
  { label: "Profiles", path: "/profiles", icon: "profiles", matches: [] },
  { label: "Budgets", path: "/budget", icon: "budget", matches: [], everyone: true },
  { label: "Settings", path: "/settings", icon: "settings", matches: [] },
];

function useCounters(projectId: string | undefined): Counters {
  const enabled = projectId !== undefined;
  const { data: attention } = useTicketCount({ projectId, attention: true }, enabled);
  const { data: liveRuns } = useRunCount({ projectId, active: true }, enabled);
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
  const logOut = useLogOut();
  const user = session?.user;
  if (!user) return null;
  return (
    <div className="identity">
      <span className="row">{user.email}</span>
      <span className="row">
        <Link to="/account">Account</Link>
        <Link to="/tokens">API tokens</Link>
        {user.instanceRole ? <Link to="/admin">Admin</Link> : null}
        <button type="button" className="link-button" onClick={() => logOut.mutate()}>
          Log out
        </button>
      </span>
    </div>
  );
}

function Initial({ name }: { name: string }) {
  return (
    <span aria-hidden="true" className="initial">
      {name.trim().charAt(0).toUpperCase() || "?"}
    </span>
  );
}

/** The current workspace, opening the list of the others and the way to create one. */
function WorkspaceSwitcher({ current }: { current: WorkspaceResponse | undefined }) {
  const { data: workspaces } = useWorkspaces();
  const others = workspaces?.filter((workspace) => workspace.slug !== current?.slug) ?? [];
  if (current === undefined && others.length === 0) return null;
  return (
    <details className="switcher workspace-switcher">
      <summary className="button">
        {current ? (
          <>
            <Initial name={current.name} />
            <span className="workspace-name">
              <span>{current.name}</span> <span className="meta">{current.role}</span>
            </span>
          </>
        ) : (
          <span className="workspace-name">Workspaces</span>
        )}
        <Chevron />
        <span className="visually-hidden">Switch workspace</span>
      </summary>
      <ul>
        {others.map((workspace) => (
          <li key={workspace.slug}>
            <Link to={workspaceHome(workspace.slug)}>
              <span>{workspace.name}</span> <span className="meta">{workspace.role}</span>
            </Link>
          </li>
        ))}
        <li>
          <Link to={NEW_WORKSPACE}>Create a workspace</Link>
        </li>
      </ul>
    </details>
  );
}

/** The project the pages show, once the workspace has several. */
function ProjectSwitcher() {
  const id = useId();
  const { set } = useFilters();
  const { project, projects, shownName } = useProject();
  if (shownName === undefined) return null;
  return (
    <div className="field project-switcher">
      <label htmlFor={id}>Project</label>
      <select
        id={id}
        value={project?.id}
        onChange={(event) => set({ project: event.target.value, repositoryId: undefined })}
      >
        {projects?.map((choice) => (
          <option key={choice.id} value={choice.id}>
            {choice.name}
          </option>
        ))}
      </select>
    </div>
  );
}

function NavLinks({
  slug,
  items,
  label,
  counters,
}: {
  slug: string;
  items: readonly Item[];
  label: string;
  counters?: Counters;
}) {
  const { pathname } = useLocation();
  const { get } = useFilters();
  const chosen = get("project");
  const here = pathname.slice(workspaceHome(slug).length) || "/";
  const isActive = (item: Item) =>
    here === item.path || item.matches.some((prefix) => here.startsWith(prefix));
  const to = (path: string) => (chosen ? `${path}?project=${encodeURIComponent(chosen)}` : path);
  return (
    <nav aria-label={label} className="nav-list">
      {items.map((item) => (
        <WorkspaceLink
          key={item.path}
          to={to(item.path)}
          className="nav-link"
          aria-current={isActive(item) ? "page" : undefined}
        >
          {ICONS[item.icon]}
          {item.label}{" "}
          {item.counter && counters ? (
            <Badge counter={item.counter} count={counters[item.counter]} />
          ) : null}
        </WorkspaceLink>
      ))}
    </nav>
  );
}

function WorkspaceNav({ workspace }: { workspace: WorkspaceResponse }) {
  const { get } = useFilters();
  const { project, shownName } = useProject();
  const counters = useCounters(project?.id);
  const chosen = get("project");
  const items = ITEMS.filter((item) => !item.freeText || readsTranscripts(workspace.role));
  const settings = SETTINGS.filter(
    (item) =>
      (item.everyone || managesWorkspace(workspace.role)) &&
      (!item.severalProjects || shownName !== undefined),
  );
  return (
    <>
      <WorkspaceLink
        to={chosen ? `/?project=${encodeURIComponent(chosen)}` : "/"}
        className="brand"
      >
        <Logo />
        Fournil
      </WorkspaceLink>
      <WorkspaceSwitcher key={workspace.slug} current={workspace} />
      <ProjectSwitcher />
      <NavLinks slug={workspace.slug} items={items} label="Main" counters={counters} />
      <div className="nav-section">
        <span className="nav-heading">Workspace</span>
        <NavLinks slug={workspace.slug} items={settings} label="Workspace" />
      </div>
    </>
  );
}

export function Nav() {
  const workspace = useOptionalWorkspace();
  return (
    <aside className="side">
      {workspace ? (
        <WorkspaceNav workspace={workspace} />
      ) : (
        <>
          <Link to="/" className="brand">
            <Logo />
            Fournil
          </Link>
          <WorkspaceSwitcher current={undefined} />
        </>
      )}
      <div className="side-foot">
        {workspace ? <Freshness /> : null}
        <Identity />
      </div>
    </aside>
  );
}
