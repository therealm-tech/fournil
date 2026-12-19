import { useBudgets } from "../api/models";
import { useMilestones, useRepositoryIndex, useTicketPages } from "../api/queries";
import type { TicketsQuery } from "../api/types";
import { GROUPS } from "../board";
import { RepoPicker } from "../components/RepoPicker";
import { Failure, Loading } from "../components/states";
import { TicketTable } from "../components/TicketTable";
import { joinList, splitList, useFilters } from "../filters";
import { useProject } from "../project";

const PAGE = 50;

const OPEN_STATES = GROUPS.filter((group) => group.id !== "merged")
  .flatMap((group) => group.states)
  .join(",");

type StateChoice = "open" | "attention" | "merged" | "closed" | "untracked" | "all";

interface StateOption {
  id: StateChoice;
  label: string;
  query: TicketsQuery;
}

const OPEN: StateOption = { id: "open", label: "Open", query: { state: OPEN_STATES } };

const STATE_CHOICES: readonly StateOption[] = [
  OPEN,
  { id: "attention", label: "Needs a person", query: { attention: true } },
  { id: "merged", label: "Merged", query: { state: "merged" } },
  { id: "closed", label: "Closed", query: { state: "closed" } },
  { id: "untracked", label: "Label removed", query: { state: "untracked" } },
  { id: "all", label: "All", query: {} },
];

function stateChoice(value: string | undefined): StateOption {
  return STATE_CHOICES.find((choice) => choice.id === value) ?? OPEN;
}

function StateFilter({
  selected,
  onSelect,
}: {
  selected: StateChoice;
  onSelect: (choice: StateChoice) => void;
}) {
  return (
    <fieldset className="row choices">
      <legend className="visually-hidden">State</legend>
      {STATE_CHOICES.map((choice) => (
        <button
          key={choice.id}
          type="button"
          className="toggle"
          aria-pressed={selected === choice.id}
          onClick={() => onSelect(choice.id)}
        >
          {choice.label}
        </button>
      ))}
    </fieldset>
  );
}

function MilestoneFilter({
  projectName,
  value,
  onChange,
}: {
  projectName: string | undefined;
  value: string | undefined;
  onChange: (title: string) => void;
}) {
  const milestones = useMilestones(projectName);
  return (
    <div className="field">
      <label htmlFor="tickets-milestone">Milestone</label>
      <select
        id="tickets-milestone"
        value={value ?? ""}
        onChange={(event) => onChange(event.target.value)}
      >
        <option value="">All</option>
        {milestones.data?.items.map((milestone) => (
          <option key={milestone.title} value={milestone.title}>
            {milestone.title}
          </option>
        ))}
      </select>
    </div>
  );
}

function ProfileFilter({
  value,
  onChange,
}: {
  value: string | undefined;
  onChange: (profile: string) => void;
}) {
  const budgets = useBudgets();
  return (
    <div className="field">
      <label htmlFor="tickets-profile">Profile</label>
      <select
        id="tickets-profile"
        value={value ?? ""}
        onChange={(event) => onChange(event.target.value)}
      >
        <option value="">All</option>
        {budgets.data?.map(({ profileName }) => (
          <option key={profileName ?? ""} value={profileName ?? "defaults"}>
            {profileName ?? "defaults"}
          </option>
        ))}
      </select>
    </div>
  );
}

/** Every ticket Fournil worked on in the project, any milestone or state, the open ones first. */
export function Tickets() {
  const { get, set } = useFilters();
  const { project, error } = useProject();
  const state = stateChoice(get("state"));
  const milestoneTitle = get("milestone");
  const profileName = get("profile");
  const repositoryId = get("repositoryId");
  const q = get("q");
  const query: TicketsQuery = {
    ...state.query,
    ...(project ? { projectName: project.name } : {}),
    ...(milestoneTitle ? { milestoneTitle } : {}),
    ...(profileName ? { profileName } : {}),
    ...(repositoryId ? { repositoryId } : {}),
    ...(q ? { q } : {}),
  };
  const pages = useTicketPages(query, PAGE, project !== undefined);
  const repository = useRepositoryIndex(project?.name);
  const tickets = pages.data?.pages.flatMap((page) => page.items) ?? [];
  const total = pages.data?.pages[0]?.total;

  if (error) return <Failure error={error} />;

  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          {project && <span className="meta">{project.name}</span>}
          <h1>
            Tickets <span className="meta-l">{total ?? ""}</span>
          </h1>
        </div>
        <div className="page-actions">
          <div className="field find">
            <label htmlFor="tickets-find">Find</label>
            <input
              id="tickets-find"
              type="search"
              placeholder="Title or #number"
              value={q ?? ""}
              onChange={(event) => set({ q: event.target.value })}
            />
          </div>
        </div>
      </div>
      <div className="stack">
        <StateFilter
          selected={state.id}
          onSelect={(choice) => set({ state: choice === "open" ? undefined : choice })}
        />
        <div className="filters">
          <MilestoneFilter
            projectName={project?.name}
            value={milestoneTitle}
            onChange={(title) => set({ milestone: title })}
          />
          <ProfileFilter value={profileName} onChange={(profile) => set({ profile })} />
          <div className="picker-slot">
            <RepoPicker
              projectName={project?.name}
              selected={splitList(repositoryId)}
              onChange={(ids) => set({ repositoryId: joinList(ids) })}
            />
          </div>
        </div>
      </div>
      <section className="section" aria-label="Tickets">
        {pages.error ? (
          <Failure error={pages.error} />
        ) : pages.data === undefined ? (
          <Loading />
        ) : (
          <TicketTable tickets={tickets} repository={repository} empty="No ticket matches." />
        )}
        {pages.hasNextPage && (
          <button type="button" className="button more" onClick={() => pages.fetchNextPage()}>
            Show more
          </button>
        )}
      </section>
    </main>
  );
}
