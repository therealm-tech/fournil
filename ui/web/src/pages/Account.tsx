import { type FormEvent, useId, useState } from "react";
import { useLocation } from "react-router";
import { useChangePassword, useUnlinkIdentity } from "../api/accounts";
import { loginError } from "../api/auth";
import { ApiError } from "../api/client";
import { useSession } from "../api/queries";
import type { SessionResponse, UserResponse, WorkspaceResponse } from "../api/types";
import { useLeave, useWorkspaces } from "../api/workspaces";
import { Confirm } from "../components/Confirm";
import { ProviderLogin } from "../components/Login";
import { Failure, Loaded } from "../components/states";
import { forgetWorkspace } from "../workspace";
import { MIN_PASSWORD } from "./Invite";
import { memberFailure } from "./Members";

function ChangePassword() {
  const change = useChangePassword();
  const currentId = useId();
  const newId = useId();
  const newHint = useId();
  const [open, setOpen] = useState(false);
  const [currentPassword, setCurrent] = useState("");
  const [password, setPassword] = useState("");

  if (!open) {
    return (
      <button type="button" className="button small" onClick={() => setOpen(true)}>
        Change password
      </button>
    );
  }
  const submit = (event: FormEvent) => {
    event.preventDefault();
    change.mutate({ currentPassword, password }, { onSuccess: () => setOpen(false) });
  };
  return (
    <form className="stack" aria-label="Change password" onSubmit={submit}>
      <div className="field">
        <label htmlFor={currentId}>Current password</label>
        <input
          id={currentId}
          type="password"
          autoComplete="current-password"
          required
          value={currentPassword}
          onChange={(event) => setCurrent(event.target.value)}
        />
      </div>
      <div className="field">
        <label htmlFor={newId}>New password</label>
        <input
          id={newId}
          type="password"
          autoComplete="new-password"
          required
          minLength={MIN_PASSWORD}
          aria-describedby={newHint}
          value={password}
          onChange={(event) => setPassword(event.target.value)}
        />
        <span id={newHint} className="meta">
          {MIN_PASSWORD} characters or more. Saving logs you out everywhere else. API tokens keep
          working.
        </span>
      </div>
      {change.error instanceof ApiError && change.error.status === 401 ? (
        <p className="error">Wrong current password.</p>
      ) : change.error ? (
        <Failure error={change.error} />
      ) : null}
      <div className="row">
        <button type="submit" className="button primary small" disabled={change.isPending}>
          Save password
        </button>
        <button type="button" className="link-button" onClick={() => setOpen(false)}>
          Cancel
        </button>
      </div>
    </form>
  );
}

function Password({ user }: { user: UserResponse }) {
  if (user.instanceRole === "super_admin") {
    return (
      <li className="stack">
        <strong>Password</strong>
        <span className="meta">
          Managed by the instance configuration. A restart resets it from the file.
        </span>
      </li>
    );
  }
  if (!user.hasPassword) return null;
  return (
    <li className="stack">
      <strong>Local password</strong>
      <ChangePassword />
    </li>
  );
}

function SignInMethods({ session, user }: { session: SessionResponse; user: UserResponse }) {
  const unlink = useUnlinkIdentity();
  const canUnlink = user.hasPassword || user.identities.length > 1;
  const nameOf = (providerId: string) =>
    session.providers.find((p) => p.id === providerId)?.name ?? providerId;
  const unlinked = session.providers.filter(
    (provider) => !user.identities.some((identity) => identity.providerId === provider.id),
  );
  return (
    <section className="section stack" aria-label="Sign-in methods">
      <h2>Sign-in methods</h2>
      <ul className="plain-list stack">
        <Password user={user} />
        {user.identities.map((identity) => (
          <li key={identity.id} className="row">
            <span>
              <strong>{nameOf(identity.providerId)}</strong> @{identity.handle}
            </span>
            {canUnlink ? (
              <button
                type="button"
                className="button small"
                disabled={unlink.isPending}
                onClick={() => unlink.mutate(identity.id)}
              >
                Unlink
              </button>
            ) : null}
          </li>
        ))}
      </ul>
      {unlink.error ? <Failure error={unlink.error} /> : null}
      {unlinked.length > 0 ? (
        <div className="row">
          {unlinked.map((provider) => (
            <ProviderLogin
              key={provider.id}
              loginUrl={provider.loginUrl}
              fields={{ link: "true", returnTo: "/account" }}
              className="button small"
            >
              {`Link ${provider.name}`}
            </ProviderLogin>
          ))}
        </div>
      ) : null}
    </section>
  );
}

function Membership({ workspace, userId }: { workspace: WorkspaceResponse; userId: string }) {
  const leave = useLeave();
  return (
    <li className="stack">
      <span className="row">
        <span>
          <strong>{workspace.name}</strong> <span className="meta">{workspace.role}</span>
        </span>
        <Confirm
          label="Leave"
          question={`Leave ${workspace.name}?`}
          pending={leave.isPending}
          onConfirm={() =>
            leave.mutate({ slug: workspace.slug, userId }, { onSuccess: forgetWorkspace })
          }
        >
          <p className="meta">Only a new invitation brings you back.</p>
        </Confirm>
      </span>
      {leave.error ? memberFailure(leave.error) : null}
    </li>
  );
}

function Workspaces({ user }: { user: UserResponse }) {
  const workspaces = useWorkspaces();
  return (
    <section className="section stack" aria-label="Workspaces">
      <h2>Workspaces</h2>
      <Loaded query={workspaces}>
        {(data) =>
          data.length === 0 ? (
            <p className="meta">You are in no workspace.</p>
          ) : (
            <ul className="plain-list stack">
              {data.map((workspace) => (
                <Membership key={workspace.slug} workspace={workspace} userId={user.id} />
              ))}
            </ul>
          )
        }
      </Loaded>
    </section>
  );
}

export function Account() {
  const session = useSession();
  const location = useLocation();
  const error = loginError(new URLSearchParams(location.search).get("error"));
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <h1>Account</h1>
        </div>
      </div>
      {error ? (
        <p className="error" role="alert">
          {error}
        </p>
      ) : null}
      <Loaded query={session}>
        {(data) =>
          data.user ? (
            <>
              <SignInMethods session={data} user={data.user} />
              <Workspaces user={data.user} />
            </>
          ) : null
        }
      </Loaded>
    </main>
  );
}
