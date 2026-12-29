import { type FormEvent, useId, useState } from "react";
import { useForgeConnections } from "../api/connections";
import { useProjects } from "../api/queries";
import type {
  ForgeConnectionResponse,
  ProjectResponse,
  RepositoryResponse,
  RepositorySettings,
} from "../api/types";
import {
  useAssignProjects,
  useAttachedRepositories,
  useDetachRepository,
  useUpdateRepositorySettings,
} from "../api/workspaces";
import { AttachRepositories } from "../components/AttachRepositories";
import { Confirm } from "../components/Confirm";
import { Eyebrow } from "../components/Eyebrow";
import { ModelFailure } from "../components/models";
import { ForgeLabel } from "../components/repository";
import { Empty, Failure, Loaded } from "../components/states";
import { plural } from "../format";
import { lines } from "../lines";
import { managesWorkspace } from "../roles";
import { useWorkspace } from "../workspace";

type ToolingKind = RepositorySettings["tooling"]["kind"];

function words(text: string): string[] {
  return text.split(/[\s,]+/).filter(Boolean);
}

function SettingsForm({
  repository,
  settings,
  onDone,
}: {
  repository: RepositoryResponse;
  settings: RepositorySettings;
  onDone: () => void;
}) {
  const update = useUpdateRepositorySettings(repository.id);
  const id = useId();
  const [concurrency, setConcurrency] = useState(String(settings.concurrency));
  const [autoMerge, setAutoMerge] = useState(settings.autoMerge);
  const [authors, setAuthors] = useState((settings.allowedAuthors ?? []).join(", "));
  const [paths, setPaths] = useState(settings.sensitivePaths.join("\n"));
  const [priorities, setPriorities] = useState(settings.priorityLabels.join("\n"));
  const [allowed, setAllowed] = useState(settings.allowedPaths.join("\n"));
  const [tools, setTools] = useState(settings.tooling.kind);
  const [image, setImage] = useState(
    settings.tooling.kind === "image" ? settings.tooling.image : "",
  );

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const allowedAuthors = words(authors);
    update.mutate(
      {
        concurrency: Number(concurrency),
        autoMerge,
        allowedAuthors: allowedAuthors.length > 0 ? allowedAuthors : null,
        sensitivePaths: lines(paths),
        priorityLabels: lines(priorities),
        allowedPaths: lines(allowed),
        tooling: tools === "image" ? { kind: tools, image: image.trim() } : { kind: tools },
      },
      { onSuccess: onDone },
    );
  };

  return (
    <form className="stack-l" onSubmit={submit}>
      <div className="field fit">
        <label htmlFor={`${id}-concurrency`}>Runs at once</label>
        <input
          id={`${id}-concurrency`}
          type="number"
          inputMode="numeric"
          min={1}
          max={100}
          required
          value={concurrency}
          onChange={(event) => setConcurrency(event.target.value)}
        />
      </div>
      <div className="field fit">
        <label htmlFor={`${id}-tools`}>Tools</label>
        <select
          id={`${id}-tools`}
          value={tools}
          onChange={(event) => setTools(event.target.value as ToolingKind)}
        >
          <option value="default">From the repository</option>
          <option value="none">None installed</option>
          <option value="image">Own image</option>
        </select>
      </div>
      {tools === "image" ? (
        <div className="field">
          <label htmlFor={`${id}-image`}>Tools image</label>
          <input
            id={`${id}-image`}
            className="mono"
            autoComplete="off"
            spellCheck={false}
            required
            placeholder="ghcr.io/acme/tools@sha256:…"
            aria-describedby={`${id}-image-hint`}
            value={image}
            onChange={(event) => setImage(event.target.value)}
          />
          <span id={`${id}-image-hint`} className="meta">
            Its full name and digest. It needs bash and git.
          </span>
        </div>
      ) : null}
      <div className="field">
        <label htmlFor={`${id}-priorities`}>Priority labels</label>
        <textarea
          id={`${id}-priorities`}
          className="mono"
          rows={3}
          spellCheck={false}
          placeholder="priority: high"
          aria-describedby={`${id}-priorities-hint`}
          value={priorities}
          onChange={(event) => setPriorities(event.target.value)}
        />
        <span id={`${id}-priorities-hint`} className="meta">
          One per line, the most urgent first. Tickets with none of them go last.
        </span>
      </div>
      <label className="row">
        <input
          type="checkbox"
          checked={autoMerge}
          onChange={(event) => setAutoMerge(event.target.checked)}
        />
        Merge pull requests that pass their checks and review
      </label>
      <div className="field">
        <label htmlFor={`${id}-paths`}>Sensitive paths</label>
        <textarea
          id={`${id}-paths`}
          className="mono"
          rows={3}
          spellCheck={false}
          placeholder="deploy/**"
          aria-describedby={`${id}-paths-hint`}
          value={paths}
          onChange={(event) => setPaths(event.target.value)}
        />
        <span id={`${id}-paths-hint`} className="meta">
          One glob per line, on top of the workspace's. A person merges what touches them.
        </span>
      </div>
      <div className="field">
        <label htmlFor={`${id}-allowed`}>Allowed paths</label>
        <textarea
          id={`${id}-allowed`}
          className="mono"
          rows={3}
          spellCheck={false}
          placeholder="docs/package.json"
          aria-describedby={`${id}-allowed-hint`}
          value={allowed}
          onChange={(event) => setAllowed(event.target.value)}
        />
        <span id={`${id}-allowed-hint`} className="meta">
          Files the workspace's sensitive paths leave alone in this repository.
        </span>
      </div>
      <div className="field">
        <label htmlFor={`${id}-authors`}>Only issues opened by</label>
        <input
          id={`${id}-authors`}
          className="mono"
          autoComplete="off"
          spellCheck={false}
          aria-describedby={`${id}-authors-hint`}
          value={authors}
          onChange={(event) => setAuthors(event.target.value)}
        />
        <span id={`${id}-authors-hint`} className="meta">
          Forge accounts, separated by commas. Leave empty for anyone.
        </span>
      </div>
      <span className="row">
        <button type="submit" className="button primary" disabled={update.isPending}>
          Save
        </button>
        <button type="button" className="button" onClick={onDone}>
          Cancel
        </button>
      </span>
      {update.error ? <ModelFailure error={update.error} /> : null}
    </form>
  );
}

function ProjectsForm({
  repository,
  projects,
  onDone,
}: {
  repository: RepositoryResponse;
  projects: ProjectResponse[];
  onDone: () => void;
}) {
  const assign = useAssignProjects(repository.id);
  const [chosen, setChosen] = useState(repository.projectIds);
  const submit = (event: FormEvent) => {
    event.preventDefault();
    assign.mutate(chosen, { onSuccess: onDone });
  };
  return (
    <form className="stack-l" onSubmit={submit}>
      <fieldset className="field">
        <legend>Projects</legend>
        {projects.map(({ id, name }) => (
          <label key={id} className="row">
            <input
              type="checkbox"
              checked={chosen.includes(id)}
              onChange={(event) =>
                setChosen(event.target.checked ? [...chosen, id] : chosen.filter((c) => c !== id))
              }
            />
            {name}
          </label>
        ))}
        <span className="meta">
          With none, it joins the default one. Tickets not started that depend on one they no longer
          share a project with go to a person.
        </span>
      </fieldset>
      <span className="row">
        <button type="submit" className="button primary" disabled={assign.isPending}>
          Save
        </button>
        <button type="button" className="button" onClick={onDone}>
          Cancel
        </button>
      </span>
      {assign.error ? <ModelFailure error={assign.error} /> : null}
    </form>
  );
}

interface RowActions {
  onEdit: () => void;
  onProjects: () => void;
}

function RepositoryRow({
  repository,
  connection,
  projects,
  actions,
}: {
  repository: RepositoryResponse;
  /** The connection it is reached through, once read. */
  connection?: ForgeConnectionResponse | undefined;
  /** The workspace's, when it has several. */
  projects: ProjectResponse[];
  /** Absent for those who may only read. */
  actions?: RowActions;
}) {
  const detach = useDetachRepository();
  const { settings, activeRuns } = repository;
  return (
    <tr>
      <th scope="row">
        <span className="repository">
          <a href={repository.url}>{repository.path}</a> <ForgeLabel repository={repository} />
        </span>
        {detach.error ? <Failure error={detach.error} /> : null}
      </th>
      <td>{repository.usage === "managed" ? "Managed" : "Context"}</td>
      <td>
        {connection?.name ?? "—"}
        {connection?.unusableReason ? (
          <>
            {" "}
            <span className="badge alert">Unusable</span>
          </>
        ) : null}
      </td>
      {projects.length > 0 ? (
        <td>
          {projects
            .filter(({ id }) => repository.projectIds.includes(id))
            .map(({ name }) => name)
            .join(", ")}
        </td>
      ) : null}
      <td className="num">{settings ? settings.concurrency : "—"}</td>
      <td>{settings ? (settings.autoMerge ? "On" : "Off") : "—"}</td>
      {actions ? (
        <td className="right">
          <span className="row">
            {settings ? (
              <button
                type="button"
                className="button small"
                aria-label={`Edit ${repository.path}`}
                onClick={actions.onEdit}
              >
                Edit
              </button>
            ) : null}
            {projects.length > 0 ? (
              <button
                type="button"
                className="button small"
                aria-label={`Projects of ${repository.path}`}
                onClick={actions.onProjects}
              >
                Projects
              </button>
            ) : null}
            <Confirm
              label="Detach"
              question={`Detach ${repository.path}?`}
              pending={detach.isPending}
              onConfirm={() => detach.mutate(repository.id)}
            >
              <p className="meta">
                {repository.usage === "context"
                  ? "Agents no longer read it."
                  : activeRuns > 0
                    ? `Cancels ${plural(activeRuns, "run")} in progress. Its history stays readable.`
                    : "No ticket of it starts any more. Its history stays readable."}
              </p>
            </Confirm>
          </span>
        </td>
      ) : null}
    </tr>
  );
}

function RepositoryTable({
  repositories,
  projects,
  actionsOf,
}: {
  repositories: RepositoryResponse[];
  /** The workspace's, when it has several. */
  projects: ProjectResponse[];
  /** Absent for those who may only read. */
  actionsOf?: (repository: RepositoryResponse) => RowActions;
}) {
  const connections = useForgeConnections().data ?? [];
  if (repositories.length === 0) return <Empty>No repository attached.</Empty>;
  return (
    <section className="section" aria-label="Attached repositories">
      <div className="scroll">
        <table className="table">
          <thead>
            <tr>
              <th scope="col">Repository</th>
              <th scope="col">Use</th>
              <th scope="col">Connection</th>
              {projects.length > 0 ? <th scope="col">Projects</th> : null}
              <th scope="col">Runs at once</th>
              <th scope="col">Auto-merge</th>
              {actionsOf ? (
                <th scope="col" className="right">
                  <span className="visually-hidden">Actions</span>
                </th>
              ) : null}
            </tr>
          </thead>
          <tbody>
            {repositories.map((repository) => (
              <RepositoryRow
                key={repository.id}
                repository={repository}
                connection={connections.find(({ id }) => id === repository.connectionId)}
                projects={projects}
                {...(actionsOf ? { actions: actionsOf(repository) } : {})}
              />
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

type Editing =
  | { kind: "attach" }
  | { kind: "edit"; repository: RepositoryResponse; settings: RepositorySettings }
  | { kind: "projects"; repository: RepositoryResponse }
  | undefined;

/** The repositories attached to the workspace, which its owners and admins attach and set up. */
export function Repositories() {
  const attached = useAttachedRepositories();
  const { data: all = [] } = useProjects();
  const projects = all.length > 1 ? all : [];
  const { role } = useWorkspace();
  const manages = managesWorkspace(role);
  const [editing, setEditing] = useState<Editing>(undefined);
  const done = () => setEditing(undefined);
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <Eyebrow />
          <h1>Repositories</h1>
        </div>
        {manages ? (
          <button
            type="button"
            className="button primary"
            onClick={() => setEditing({ kind: "attach" })}
          >
            Attach repositories
          </button>
        ) : null}
      </div>
      {editing?.kind === "attach" ? (
        <section className="box" aria-label="Attach repositories">
          <h2>Attach repositories</h2>
          <AttachRepositories onDone={done} onCancel={done} />
        </section>
      ) : null}
      <Loaded query={attached}>
        {(repositories) => (
          <RepositoryTable
            repositories={repositories}
            projects={projects}
            {...(manages
              ? {
                  actionsOf: (repository: RepositoryResponse) => ({
                    onEdit: () =>
                      repository.settings
                        ? setEditing({ kind: "edit", repository, settings: repository.settings })
                        : undefined,
                    onProjects: () => setEditing({ kind: "projects", repository }),
                  }),
                }
              : {})}
          />
        )}
      </Loaded>
      {editing?.kind === "edit" ? (
        <section className="box" aria-label="Edit repository">
          <h2>Edit {editing.repository.path}</h2>
          <SettingsForm
            key={editing.repository.id}
            repository={editing.repository}
            settings={editing.settings}
            onDone={done}
          />
        </section>
      ) : null}
      {editing?.kind === "projects" ? (
        <section className="box" aria-label="Repository projects">
          <h2>{editing.repository.path}</h2>
          <ProjectsForm
            key={editing.repository.id}
            repository={editing.repository}
            projects={projects}
            onDone={done}
          />
        </section>
      ) : null}
    </main>
  );
}
