import { useCosts, useTicketCount, useTicketPages } from "../api/queries";
import type { TicketsQuery } from "../api/types";
import { OPEN_STATES } from "../board";
import { Eyebrow } from "../components/Eyebrow";
import { RepoPicker } from "../components/RepoPicker";
import { Failure, Loading } from "../components/states";
import { TicketTable } from "../components/TicketTable";
import { joinList, splitList, useFilters } from "../filters";
import { useProject } from "../project";

const PAGE = 50;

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

function StateButton({
  choice,
  filters,
  pressed,
  onSelect,
}: {
  choice: StateOption;
  filters: TicketsQuery;
  pressed: boolean;
  onSelect: (choice: StateChoice) => void;
}) {
  const { data: count } = useTicketCount(
    { ...choice.query, ...filters },
    filters.projectId !== undefined,
  );
  return (
    <button
      type="button"
      className="toggle"
      aria-pressed={pressed}
      onClick={() => onSelect(choice.id)}
    >
      {choice.label} {count === undefined ? null : <span className="count">{count}</span>}
    </button>
  );
}

function StateFilter({
  filters,
  selected,
  onSelect,
}: {
  /** The page's other filters, which the counts keep to. */
  filters: TicketsQuery;
  selected: StateChoice;
  onSelect: (choice: StateChoice) => void;
}) {
  return (
    <fieldset className="row choices">
      <legend className="visually-hidden">State</legend>
      {STATE_CHOICES.map((choice) => (
        <StateButton
          key={choice.id}
          choice={choice}
          filters={filters}
          pressed={selected === choice.id}
          onSelect={onSelect}
        />
      ))}
    </fieldset>
  );
}

function ProfileFilter({
  value,
  onChange,
}: {
  value: string | undefined;
  onChange: (profile: string) => void;
}) {
  const profiles = useCosts({ groupBy: "profile" });
  return (
    <div className="field">
      <label htmlFor="tickets-profile">Profile</label>
      <select
        id="tickets-profile"
        value={value ?? ""}
        onChange={(event) => onChange(event.target.value)}
      >
        <option value="">All profiles</option>
        {profiles.data?.items.map(({ key }) => (
          <option key={key} value={key}>
            {key}
          </option>
        ))}
      </select>
    </div>
  );
}

/** Every ticket Fournil worked on in the project, in any state, the open ones first. */
export function Tickets() {
  const { get, set } = useFilters();
  const { project, shownName, error } = useProject();
  const state = stateChoice(get("state"));
  const profileName = get("profile");
  const repositoryId = get("repositoryId");
  const q = get("q");
  const filters: TicketsQuery = {
    ...(project ? { projectId: project.id } : {}),
    ...(profileName ? { profileName } : {}),
    ...(repositoryId ? { repositoryId } : {}),
    ...(q ? { q } : {}),
  };
  const pages = useTicketPages({ ...state.query, ...filters }, PAGE, project !== undefined);
  const tickets = pages.data?.pages.flatMap((page) => page.items) ?? [];

  if (error) return <Failure error={error} />;

  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <Eyebrow project={shownName} />
          <h1>Tickets</h1>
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
      <div className="section">
        <StateFilter
          filters={filters}
          selected={state.id}
          onSelect={(choice) => set({ state: choice === "open" ? undefined : choice })}
        />
        <div className="filters">
          <ProfileFilter value={profileName} onChange={(profile) => set({ profile })} />
          <div className="picker-slot">
            <RepoPicker
              projectId={project?.id}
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
          <TicketTable tickets={tickets} label="Tickets" empty="No ticket matches." />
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
