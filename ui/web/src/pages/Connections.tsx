import { type FormEvent, type ReactNode, useId, useState } from "react";
import { ApiError } from "../api/client";
import {
  useCreateForgeConnection,
  useDeleteForgeConnection,
  useForgeConnections,
  useUpdateForgeConnection,
} from "../api/connections";
import type { ForgeConnectionKind, ForgeConnectionResponse } from "../api/types";
import { Confirm } from "../components/Confirm";
import { ModelFailure } from "../components/models";
import { Empty, Loaded } from "../components/states";
import { date } from "../format";

const KINDS: readonly ForgeConnectionKind[] = ["githubToken", "gitlabToken"];

export const CONNECTION_KIND_LABELS: Record<ForgeConnectionKind, string> = {
  githubToken: "GitHub fine-grained token",
  gitlabToken: "GitLab token",
};

const TOKEN_HINTS: Record<ForgeConnectionKind, string> = {
  githubToken: "A fine-grained personal access token, github_pat_…",
  gitlabToken: "A project, group or personal access token with the api scope.",
};

function Field({
  label,
  hint,
  children,
}: {
  label: string;
  hint?: string;
  children: (id: string, describedBy: string | undefined) => ReactNode;
}) {
  const id = useId();
  const hintId = useId();
  return (
    <div className="field">
      <label htmlFor={id}>{label}</label>
      {children(id, hint ? hintId : undefined)}
      {hint ? (
        <span id={hintId} className="meta">
          {hint}
        </span>
      ) : null}
    </div>
  );
}

/** Why a connection was refused, or the usual failure. */
function ConnectionFailure({ error }: { error: unknown }) {
  if (error instanceof ApiError && error.kind === "forge-unavailable") {
    return (
      <p className="error" role="alert">
        The forge did not answer. Try again in a moment.
      </p>
    );
  }
  return <ModelFailure error={error} />;
}

function TokenInput({
  id,
  describedBy,
  value,
  onChange,
}: {
  id: string;
  describedBy: string | undefined;
  value: string;
  onChange: (value: string) => void;
}) {
  return (
    <input
      id={id}
      type="password"
      autoComplete="off"
      required
      aria-describedby={describedBy}
      value={value}
      onChange={(event) => onChange(event.target.value)}
    />
  );
}

function AddConnection({ onDone }: { onDone: () => void }) {
  const create = useCreateForgeConnection();
  const [kind, setKind] = useState<ForgeConnectionKind>("githubToken");
  const [name, setName] = useState("");
  const [url, setUrl] = useState("");
  const [credential, setCredential] = useState("");
  const gitlab = kind === "gitlabToken";

  const submit = (event: FormEvent) => {
    event.preventDefault();
    create.mutate(
      { name: name.trim(), kind, credential, ...(gitlab ? { url: url.trim() } : {}) },
      { onSuccess: onDone },
    );
  };

  return (
    <form className="stack-l" onSubmit={submit}>
      <div className="row" role="radiogroup" aria-label="Kind">
        {KINDS.map((option) => (
          <label key={option} className="row">
            <input
              type="radio"
              name="kind"
              checked={kind === option}
              onChange={() => setKind(option)}
            />
            {CONNECTION_KIND_LABELS[option]}
          </label>
        ))}
      </div>
      <Field label="Name">
        {(id) => (
          <input
            id={id}
            required
            maxLength={80}
            value={name}
            onChange={(event) => setName(event.target.value)}
          />
        )}
      </Field>
      {gitlab ? (
        <Field label="GitLab URL" hint="https:// on a host the operator allows.">
          {(id, describedBy) => (
            <input
              id={id}
              type="url"
              required
              className="mono"
              placeholder="https://gitlab.example.com"
              aria-describedby={describedBy}
              value={url}
              onChange={(event) => setUrl(event.target.value)}
            />
          )}
        </Field>
      ) : null}
      <Field label="Token" hint={TOKEN_HINTS[kind]}>
        {(id, describedBy) => (
          <TokenInput
            id={id}
            describedBy={describedBy}
            value={credential}
            onChange={setCredential}
          />
        )}
      </Field>
      <span className="row">
        <button type="submit" className="button primary" disabled={create.isPending}>
          {create.isPending ? "Checking…" : "Add connection"}
        </button>
        <button type="button" className="button" onClick={onDone}>
          Cancel
        </button>
      </span>
      <p className="meta">
        Fournil asks the forge who the token belongs to first. The token is encrypted and never
        shown again.
      </p>
      {create.error ? <ConnectionFailure error={create.error} /> : null}
    </form>
  );
}

function EditConnection({
  connection,
  onDone,
}: {
  connection: ForgeConnectionResponse;
  onDone: () => void;
}) {
  const update = useUpdateForgeConnection(connection.id);
  const [name, setName] = useState(connection.name);
  const [credential, setCredential] = useState("");

  const submit = (event: FormEvent) => {
    event.preventDefault();
    update.mutate(
      { name: name.trim(), ...(credential ? { credential } : {}) },
      { onSuccess: onDone },
    );
  };

  return (
    <form className="stack-l" onSubmit={submit}>
      <Field label="Name">
        {(id) => (
          <input
            id={id}
            required
            maxLength={80}
            value={name}
            onChange={(event) => setName(event.target.value)}
          />
        )}
      </Field>
      <Field label="New token" hint="Leave empty to keep the current one.">
        {(id, describedBy) => (
          <input
            id={id}
            type="password"
            autoComplete="off"
            aria-describedby={describedBy}
            value={credential}
            onChange={(event) => setCredential(event.target.value)}
          />
        )}
      </Field>
      <span className="row">
        <button type="submit" className="button primary" disabled={update.isPending}>
          {update.isPending && credential ? "Checking…" : "Save"}
        </button>
        <button type="button" className="button" onClick={onDone}>
          Cancel
        </button>
      </span>
      {update.error ? <ConnectionFailure error={update.error} /> : null}
    </form>
  );
}

/** Whether the connection serves, and until when. */
export function ConnectionHealth({ connection }: { connection: ForgeConnectionResponse }) {
  if (connection.unusableReason) {
    return <span className="badge alert">Unusable: {connection.unusableReason}</span>;
  }
  if (connection.expiresAt === null || connection.expiresAt === undefined) {
    return <span className="meta">No expiry</span>;
  }
  const soon = connection.expiresWithinDays;
  return soon === null || soon === undefined ? (
    <span className="meta">Expires {date(connection.expiresAt)}</span>
  ) : (
    <span className="badge alert">Expires {date(connection.expiresAt)}</span>
  );
}

function ConnectionRow({
  connection,
  onEdit,
}: {
  connection: ForgeConnectionResponse;
  onEdit: () => void;
}) {
  const remove = useDeleteForgeConnection();
  return (
    <tr>
      <th scope="row">
        <span className="stack">
          {connection.name}
          <span className="meta">
            {CONNECTION_KIND_LABELS[connection.kind]} · {connection.url}
          </span>
        </span>
        {remove.error ? <ConnectionFailure error={remove.error} /> : null}
      </th>
      <td>
        <span className="stack">
          <span className="mono">{connection.account}</span>
          {connection.scopes.length > 0 ? (
            <span className="meta">{connection.scopes.join(", ")}</span>
          ) : null}
        </span>
      </td>
      <td>
        <ConnectionHealth connection={connection} />
      </td>
      <td className="right">
        <span className="row">
          <button type="button" className="button small" onClick={onEdit}>
            Edit
          </button>
          <Confirm
            label="Delete"
            question={`Delete ${connection.name}?`}
            pending={remove.isPending}
            onConfirm={() => remove.mutate(connection.id)}
          >
            <p className="meta">Its token goes with it.</p>
          </Confirm>
        </span>
      </td>
    </tr>
  );
}

function ConnectionList({
  connections,
  onEdit,
}: {
  connections: ForgeConnectionResponse[];
  onEdit: (connection: ForgeConnectionResponse) => void;
}) {
  if (connections.length === 0) return <Empty>No forge connections.</Empty>;
  return (
    <section className="section" aria-label="Forge connections">
      <div className="scroll">
        <table className="table">
          <thead>
            <tr>
              <th scope="col">Connection</th>
              <th scope="col">Account</th>
              <th scope="col">Token</th>
              <th scope="col" className="right">
                <span className="visually-hidden">Actions</span>
              </th>
            </tr>
          </thead>
          <tbody>
            {connections.map((connection) => (
              <ConnectionRow
                key={connection.id}
                connection={connection}
                onEdit={() => onEdit(connection)}
              />
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}

type Editing = { kind: "new" } | { kind: "edit"; connection: ForgeConnectionResponse } | undefined;

/** The forge accounts the workspace reaches its repositories with: owners and admins only. */
export function Connections() {
  const connections = useForgeConnections();
  const [editing, setEditing] = useState<Editing>(undefined);
  const done = () => setEditing(undefined);
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <h1>Forge connections</h1>
        </div>
      </div>
      {editing?.kind === "new" ? (
        <section className="box" aria-label="Add a connection">
          <h2>Add a connection</h2>
          <AddConnection onDone={done} />
        </section>
      ) : editing?.kind === "edit" ? (
        <section className="box" aria-label="Edit connection">
          <h2>Edit {editing.connection.name}</h2>
          <EditConnection
            key={editing.connection.id}
            connection={editing.connection}
            onDone={done}
          />
        </section>
      ) : (
        <button
          type="button"
          className="button primary"
          onClick={() => setEditing({ kind: "new" })}
        >
          Add a connection
        </button>
      )}
      <Loaded query={connections}>
        {(list) => (
          <ConnectionList
            connections={list}
            onEdit={(connection) => setEditing({ kind: "edit", connection })}
          />
        )}
      </Loaded>
    </main>
  );
}
