import { type FormEvent, useId, useState } from "react";
import {
  useAttachRepository,
  useCreateInvitation,
  useCreateReset,
  useDeleteInvitation,
  useInstanceRepositories,
  useInvitations,
  useUpdateUser,
  useUsers,
} from "../api/accounts";
import { ApiError } from "../api/client";
import { useSession } from "../api/queries";
import type { SessionResponse, UserResponse } from "../api/types";
import { Shown } from "../components/Shown";
import { Empty, Failure, Loaded } from "../components/states";
import { date } from "../format";

const ROLES = { super_admin: "Super admin", admin: "Admin" } as const;

function methods(session: SessionResponse, user: UserResponse): string {
  const names = user.identities.map(
    (identity) =>
      session.providers.find((p) => p.id === identity.providerId)?.name ?? identity.providerId,
  );
  return [...(user.hasPassword ? ["Password"] : []), ...names].join(", ") || "None";
}

function Accounts({ session, me }: { session: SessionResponse; me: UserResponse }) {
  const users = useUsers();
  const update = useUpdateUser();
  const reset = useCreateReset();
  const [resetFor, setResetFor] = useState<string>();
  const superAdmin = me.instanceRole === "super_admin";
  return (
    <section className="section stack" aria-label="Accounts">
      <h2>Accounts</h2>
      <Loaded query={users}>
        {(items) => (
          <div className="scroll">
            <table className="table">
              <thead>
                <tr>
                  <th scope="col">Email</th>
                  <th scope="col">Sign-in methods</th>
                  <th scope="col">Instance role</th>
                  <th scope="col">State</th>
                  <th scope="col" className="right">
                    <span className="visually-hidden">Actions</span>
                  </th>
                </tr>
              </thead>
              <tbody>
                {items.map((user) => {
                  const managed = user.instanceRole !== "super_admin" && user.id !== me.id;
                  return (
                    <tr key={user.id}>
                      <th scope="row">{user.email}</th>
                      <td>{methods(session, user)}</td>
                      <td>{user.instanceRole ? ROLES[user.instanceRole] : "—"}</td>
                      <td>{user.active ? "Active" : "Disabled"}</td>
                      <td className="right">
                        {managed ? (
                          <span className="row">
                            <button
                              type="button"
                              className="button small"
                              disabled={reset.isPending}
                              onClick={() => {
                                setResetFor(user.email);
                                reset.mutate(user.id);
                              }}
                            >
                              Reset link
                            </button>
                            {superAdmin ? (
                              <button
                                type="button"
                                className="button small"
                                disabled={update.isPending}
                                onClick={() =>
                                  update.mutate({
                                    userId: user.id,
                                    change: { admin: user.instanceRole !== "admin" },
                                  })
                                }
                              >
                                {user.instanceRole === "admin" ? "Remove admin" : "Make admin"}
                              </button>
                            ) : null}
                            <button
                              type="button"
                              className="button small"
                              disabled={update.isPending}
                              onClick={() =>
                                update.mutate({ userId: user.id, change: { active: !user.active } })
                              }
                            >
                              {user.active ? "Disable" : "Enable"}
                            </button>
                          </span>
                        ) : null}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </Loaded>
      {update.error ? <Failure error={update.error} /> : null}
      {reset.error ? <Failure error={reset.error} /> : null}
      {reset.data && resetFor ? (
        <Shown label="Reset link" secret={reset.data.url}>
          <p className="meta">
            For {resetFor}. Works once, until {date(reset.data.expiresAt)}.
          </p>
        </Shown>
      ) : null}
    </section>
  );
}

function Invitations() {
  const invitations = useInvitations();
  const create = useCreateInvitation();
  const remove = useDeleteInvitation();
  return (
    <section className="section stack" aria-label="Invitations">
      <h2>Invite a local account</h2>
      <div className="row">
        <button
          type="button"
          className="button primary small"
          disabled={create.isPending}
          onClick={() => create.mutate()}
        >
          New link
        </button>
      </div>
      {create.error ? <Failure error={create.error} /> : null}
      {create.data ? (
        <Shown label="Invitation link" secret={create.data.url}>
          <p className="meta">Works once, until {date(create.data.expiresAt)}.</p>
        </Shown>
      ) : null}
      <Loaded query={invitations}>
        {(items) =>
          items.length === 0 ? (
            <Empty>No pending invitations.</Empty>
          ) : (
            <ul className="plain-list stack" aria-label="Pending invitations">
              {items.map((invitation) => (
                <li key={invitation.id} className="row">
                  <span>
                    Created {date(invitation.createdAt)}, expires {date(invitation.expiresAt)}
                  </span>
                  <button
                    type="button"
                    className="button small"
                    disabled={remove.isPending}
                    onClick={() => remove.mutate(invitation.id)}
                  >
                    Delete
                  </button>
                </li>
              ))}
            </ul>
          )
        }
      </Loaded>
      {remove.error ? <Failure error={remove.error} /> : null}
    </section>
  );
}

function attachFailure(error: unknown) {
  const known =
    error instanceof ApiError && error.kind === "held-elsewhere"
      ? "Another workspace holds this repository. Its owners or admins detach it first."
      : error instanceof ApiError && error.status === 404
        ? "No workspace has this slug."
        : undefined;
  return known ? (
    <p className="error" role="alert">
      {known}
    </p>
  ) : (
    <Failure error={error} />
  );
}

function AttachRepository() {
  const repositories = useInstanceRepositories();
  const attach = useAttachRepository();
  const repositoryId = useId();
  const workspaceId = useId();
  const [repository, setRepository] = useState("");
  const [workspaceSlug, setWorkspaceSlug] = useState("");

  const submit = (event: FormEvent) => {
    event.preventDefault();
    attach.mutate({ repositoryId: repository, workspaceSlug });
  };

  return (
    <section className="section stack" aria-label="Repositories">
      <h2>Attach a repository to a workspace</h2>
      <Loaded query={repositories}>
        {(items) =>
          items.length === 0 ? (
            <Empty>No repository in the configuration.</Empty>
          ) : (
            <form className="filters" onSubmit={submit}>
              <div className="field">
                <label htmlFor={repositoryId}>Repository</label>
                <select
                  id={repositoryId}
                  required
                  value={repository}
                  onChange={(event) => setRepository(event.target.value)}
                >
                  <option value="" disabled>
                    Choose one
                  </option>
                  {items.map((candidate) => (
                    <option key={candidate.id} value={candidate.id}>
                      {candidate.workspace
                        ? `${candidate.path} (in ${candidate.workspace.slug})`
                        : candidate.path}
                    </option>
                  ))}
                </select>
              </div>
              <div className="field">
                <label htmlFor={workspaceId}>Workspace slug</label>
                <input
                  id={workspaceId}
                  required
                  placeholder="acme"
                  value={workspaceSlug}
                  onChange={(event) => setWorkspaceSlug(event.target.value)}
                />
              </div>
              <button type="submit" className="button primary" disabled={attach.isPending}>
                Attach
              </button>
            </form>
          )
        }
      </Loaded>
      {attach.error ? attachFailure(attach.error) : null}
      {attach.isSuccess ? (
        <p className="meta" role="status">
          Attached.
        </p>
      ) : null}
    </section>
  );
}

/** The accounts of the instance, their invitations and the repositories' workspaces, for its admins. */
export function Admin() {
  const session = useSession();
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <h1>Admin</h1>
        </div>
      </div>
      <Loaded query={session}>
        {(data) =>
          data.user?.instanceRole ? (
            <>
              <Accounts session={data} me={data.user} />
              <Invitations />
              <AttachRepository />
            </>
          ) : (
            <Empty>Only admins of this instance manage its accounts.</Empty>
          )
        }
      </Loaded>
    </main>
  );
}
