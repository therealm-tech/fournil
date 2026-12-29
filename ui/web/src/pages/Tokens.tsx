import { type FormEvent, useId, useState } from "react";
import { Link } from "react-router";
import { useCreateToken, useRevokeToken, useTokens } from "../api/accounts";
import type { CreatedTokenResponse, WorkspaceResponse } from "../api/types";
import { useWorkspaces } from "../api/workspaces";
import { Shown } from "../components/Shown";
import { Empty, Failure, Loaded } from "../components/states";
import { date } from "../format";
import { lastWorkspace, NEW_WORKSPACE } from "../workspace";

const DEFAULT_DAYS = 30;
const MAX_DAYS = 90;

function Created({ created }: { created: CreatedTokenResponse }) {
  return (
    <Shown label="Token" secret={created.token}>
      <p className="meta">
        {created.name} · expires {date(created.expiresAt)}. Send it as{" "}
        <code className="mono">Authorization: Bearer {"<token>"}</code>.
      </p>
    </Shown>
  );
}

function CreateForm({ workspaces }: { workspaces: WorkspaceResponse[] }) {
  const nameId = useId();
  const workspaceId = useId();
  const daysId = useId();
  const [name, setName] = useState("");
  const [workspace, setWorkspace] = useState(
    () => (workspaces.find((w) => w.slug === lastWorkspace()) ?? workspaces[0])?.id ?? "",
  );
  const [days, setDays] = useState(DEFAULT_DAYS);
  const [createsTickets, setCreatesTickets] = useState(false);
  const create = useCreateToken();
  const submit = (event: FormEvent) => {
    event.preventDefault();
    create.mutate(
      { name, expiresInDays: days, workspaceId: workspace, createsTickets },
      { onSuccess: () => setName("") },
    );
  };
  if (workspaces.length === 0) {
    return (
      <section className="section stack" aria-label="New token">
        <h2>New token</h2>
        <p>
          A token reads one workspace. <Link to={NEW_WORKSPACE}>Create a workspace</Link> first.
        </p>
      </section>
    );
  }
  return (
    <section className="section stack" aria-label="New token">
      <h2>New token</h2>
      <p className="meta">It reads one workspace, with your role there.</p>
      <form className="filters" onSubmit={submit}>
        <div className="field">
          <label htmlFor={workspaceId}>Workspace</label>
          <select
            id={workspaceId}
            value={workspace}
            onChange={(event) => setWorkspace(event.target.value)}
          >
            {workspaces.map((w) => (
              <option key={w.id} value={w.id}>
                {w.name}
              </option>
            ))}
          </select>
        </div>
        <div className="field">
          <label htmlFor={nameId}>Name</label>
          <input
            id={nameId}
            required
            maxLength={100}
            value={name}
            onChange={(event) => setName(event.target.value)}
          />
        </div>
        <div className="field fit">
          <label htmlFor={daysId}>Expires after (days)</label>
          <input
            id={daysId}
            type="number"
            required
            min={1}
            max={MAX_DAYS}
            value={days}
            onChange={(event) => setDays(Number(event.target.value))}
          />
        </div>
        <label className="row">
          <input
            type="checkbox"
            checked={createsTickets}
            onChange={(event) => setCreatesTickets(event.target.checked)}
          />
          May create tickets
        </label>
        <button type="submit" className="button primary" disabled={create.isPending}>
          Create token
        </button>
      </form>
      {create.error ? <Failure error={create.error} /> : null}
      {create.data ? <Created created={create.data} /> : null}
    </section>
  );
}

function TokenList({ workspaces }: { workspaces: WorkspaceResponse[] }) {
  const tokens = useTokens();
  const nameOf = (id: string) => workspaces.find((w) => w.id === id)?.name ?? "—";
  const revoke = useRevokeToken();
  return (
    <Loaded query={tokens}>
      {(items) =>
        items.length === 0 ? (
          <Empty>No API tokens.</Empty>
        ) : (
          <div className="scroll">
            <table className="table">
              <thead>
                <tr>
                  <th scope="col">Name</th>
                  <th scope="col">Workspace</th>
                  <th scope="col">Creates tickets</th>
                  <th scope="col">Created</th>
                  <th scope="col">Expires</th>
                  <th scope="col">Last used</th>
                  <th scope="col" className="right">
                    <span className="visually-hidden">Actions</span>
                  </th>
                </tr>
              </thead>
              <tbody>
                {items.map((token) => (
                  <tr key={token.id}>
                    <th scope="row">{token.name}</th>
                    <td>{nameOf(token.workspaceId)}</td>
                    <td>{token.createsTickets ? "Yes" : "No"}</td>
                    <td>{date(token.createdAt)}</td>
                    <td>{date(token.expiresAt)}</td>
                    <td>{token.lastUsedAt ? date(token.lastUsedAt) : "Never"}</td>
                    <td className="right">
                      <button
                        type="button"
                        className="button small"
                        disabled={revoke.isPending}
                        onClick={() => revoke.mutate(token.id)}
                      >
                        Revoke
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )
      }
    </Loaded>
  );
}

export function Tokens() {
  const workspaces = useWorkspaces();
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <h1>API tokens</h1>
        </div>
      </div>
      <Loaded query={workspaces}>
        {(workspaces) => (
          <>
            <CreateForm workspaces={workspaces} />
            <TokenList workspaces={workspaces} />
          </>
        )}
      </Loaded>
    </main>
  );
}
