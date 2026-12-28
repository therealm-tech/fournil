import { type FormEvent, useId, useState } from "react";
import { useForgeConnections } from "../api/connections";
import type { ForgeConnectionResponse, RepositoryResponse, RepositorySettings } from "../api/types";
import {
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
import { managesWorkspace } from "../roles";
import { useWorkspace } from "../workspace";

function words(text: string): string[] {
  return text.split(/[\s,]+/).filter(Boolean);
}

function lines(text: string): string[] {
  return text
    .split("\n")
    .map((line) => line.trim())
    .filter(Boolean);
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

  const submit = (event: FormEvent) => {
    event.preventDefault();
    const allowedAuthors = words(authors);
    update.mutate(
      {
        concurrency: Number(concurrency),
        autoMerge,
        allowedAuthors: allowedAuthors.length > 0 ? allowedAuthors : null,
        sensitivePaths: lines(paths),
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
          One glob per line. A person merges what touches them. CI, dependency and agent files
          always count.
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

function RepositoryRow({
  repository,
  connection,
  onEdit,
}: {
  repository: RepositoryResponse;
  /** The connection it is reached through, once read. */
  connection?: ForgeConnectionResponse | undefined;
  /** Absent for those who may only read. */
  onEdit?: () => void;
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
      <td className="num">{settings ? settings.concurrency : "—"}</td>
      <td>{settings ? (settings.autoMerge ? "On" : "Off") : "—"}</td>
      {onEdit ? (
        <td className="right">
          <span className="row">
            {settings ? (
              <button
                type="button"
                className="button small"
                aria-label={`Edit ${repository.path}`}
                onClick={onEdit}
              >
                Edit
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
  onEdit,
}: {
  repositories: RepositoryResponse[];
  /** Absent for those who may only read. */
  onEdit?: (repository: RepositoryResponse) => void;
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
              <th scope="col">Runs at once</th>
              <th scope="col">Auto-merge</th>
              {onEdit ? (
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
                {...(onEdit ? { onEdit: () => onEdit(repository) } : {})}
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
  | undefined;

/** The repositories attached to the workspace, which its owners and admins attach and set up. */
export function Repositories() {
  const attached = useAttachedRepositories();
  const { role } = useWorkspace();
  const manages = managesWorkspace(role);
  const [editing, setEditing] = useState<Editing>(undefined);
  const done = () => setEditing(undefined);
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <Eyebrow project={undefined} />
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
            {...(manages
              ? {
                  onEdit: (repository: RepositoryResponse) =>
                    repository.settings
                      ? setEditing({ kind: "edit", repository, settings: repository.settings })
                      : undefined,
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
    </main>
  );
}
