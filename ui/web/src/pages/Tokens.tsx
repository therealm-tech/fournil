import { useId, useState } from "react";
import { useLocation } from "react-router";
import { loginHref } from "../api/auth";
import { useCreateToken, useSession } from "../api/queries";
import type { ForgeResponse, SessionResponse, TokenResponse } from "../api/types";
import { forgeLabel } from "../components/Login";
import { Empty, Failure, Loaded } from "../components/states";
import { date } from "../format";

const LIFETIMES = [7, 30, 90] as const;
const DEFAULT_LIFETIME = 30;

function forgeOf(session: SessionResponse, forgeId: string): ForgeResponse | undefined {
  return session.forges.find((forge) => forge.id === forgeId);
}

/** The forges a token would leave out, which the person can still log in to. */
function OtherForges({ session }: { session: SessionResponse }) {
  const location = useLocation();
  const others = session.forges.filter(
    (forge) => forge.loginUrl && !session.identities.some((i) => i.forgeId === forge.id),
  );
  if (others.length === 0) return null;
  return (
    <div className="banner row" role="note">
      <span>A token covers only the forges you are logged in to. Log in first to add:</span>
      {others.map((forge) => (
        <a key={forge.id} href={loginHref(forge.loginUrl ?? "", location)}>
          Log in with {forgeLabel(forge)}
        </a>
      ))}
    </div>
  );
}

function Created({ created, session }: { created: TokenResponse; session: SessionResponse }) {
  const [copied, setCopied] = useState(false);
  const copy = async () => {
    await navigator.clipboard?.writeText(created.token);
    setCopied(true);
  };
  return (
    <section className="box stack" aria-label="New token">
      <h2>New token</h2>
      <p>Copy it now: it is not shown again.</p>
      <ul className="plain-list" aria-label="Covered">
        {created.identities.map((identity) => {
          const forge = forgeOf(session, identity.forgeId);
          return (
            <li key={identity.forgeId}>
              @{identity.login} on {forge ? forgeLabel(forge) : identity.forgeId}
            </li>
          );
        })}
      </ul>
      <div className="row">
        <input
          className="token-input"
          aria-label="Token"
          readOnly
          value={created.token}
          onFocus={(event) => event.currentTarget.select()}
        />
        <button type="button" className="button small" onClick={copy}>
          {copied ? "Copied" : "Copy"}
        </button>
      </div>
      <p className="meta">
        Expires {date(created.expiresAt)} · ID <span className="mono">{created.id}</span>
      </p>
      <p className="meta">
        Send it as <code className="mono">Authorization: Bearer {"<token>"}</code>.
      </p>
    </section>
  );
}

function CreateForm({ session }: { session: SessionResponse }) {
  const lifetimeId = useId();
  const [days, setDays] = useState<number>(DEFAULT_LIFETIME);
  const create = useCreateToken();
  return (
    <>
      <section className="section stack" aria-label="Covers">
        <h2>Covers</h2>
        <ul className="plain-list">
          {session.identities.map((identity) => {
            const forge = forgeOf(session, identity.forgeId);
            return (
              <li key={identity.forgeId}>
                @{identity.login ?? identity.accountId} on{" "}
                {forge ? forgeLabel(forge) : identity.forgeId}
              </li>
            );
          })}
        </ul>
      </section>
      <OtherForges session={session} />
      <form
        className="filters"
        onSubmit={(event) => {
          event.preventDefault();
          create.mutate({ expiresInDays: days });
        }}
      >
        <div className="field fit">
          <label htmlFor={lifetimeId}>Expires in</label>
          <select
            id={lifetimeId}
            value={days}
            onChange={(event) => setDays(Number(event.target.value))}
          >
            {LIFETIMES.map((lifetime) => (
              <option key={lifetime} value={lifetime}>
                {lifetime} days
              </option>
            ))}
          </select>
        </div>
        <button type="submit" className="button primary" disabled={create.isPending}>
          Create token
        </button>
      </form>
      {create.error ? <Failure error={create.error} /> : null}
      {create.data ? <Created created={create.data} session={session} /> : null}
    </>
  );
}

export function Tokens() {
  const session = useSession();
  return (
    <main className="page">
      <div className="page-head">
        <div className="page-title">
          <h1>API tokens</h1>
        </div>
      </div>
      <Loaded query={session}>
        {(data) =>
          data.canCreateTokens ? (
            <CreateForm session={data} />
          ) : (
            <Empty>This Fournil creates no API tokens: it runs without a session key file.</Empty>
          )
        }
      </Loaded>
    </main>
  );
}
