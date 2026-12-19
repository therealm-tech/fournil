import { type FormEvent, type ReactNode, useEffect, useId, useState } from "react";
import { Link, useLocation, useNavigate } from "react-router";
import { useLogIn } from "../api/accounts";
import { loginError } from "../api/auth";
import { ApiError } from "../api/client";
import { useSession } from "../api/queries";
import { Logo } from "./logo";
import { Failure } from "./states";

/** The page of a person who is not signed in: a brand, a title, and what they do there. */
export function Gate({ title, children }: { title: string; children: ReactNode }) {
  return (
    <main className="login">
      <span className="brand">
        <Logo />
        Fournil
      </span>
      <h1>{title}</h1>
      {children}
    </main>
  );
}

/**
 * The secret after the `#` of an invitation or reset link. The address loses it once read, so
 * that it stays out of the history.
 */
export function useLinkSecret(): string {
  const location = useLocation();
  const navigate = useNavigate();
  const [secret] = useState(() => location.hash.slice(1));
  useEffect(() => {
    if (location.hash) void navigate(location.pathname, { replace: true });
  }, [location.hash, location.pathname, navigate]);
  return secret;
}

/** What an invitation or reset link shows once used, expired or unknown. */
export function InvalidLink({
  children = <p>Ask an admin of this instance for a new one.</p>,
}: {
  children?: ReactNode;
}) {
  return (
    <Gate title="This link no longer works">
      {children}
      <Link className="button" to="/login">
        Go to log in
      </Link>
    </Gate>
  );
}

/** Whether the API refused an invitation or reset link. */
export function isInvalidLink(error: unknown): boolean {
  return error instanceof ApiError && error.kind === "invalid-link";
}

/** A wait in whole minutes, one at least. */
export function minutes(seconds: number | undefined): string {
  const count = Math.max(1, Math.ceil((seconds ?? 60) / 60));
  return count === 1 ? "1 minute" : `${count} minutes`;
}

function logInFailure(error: unknown): ReactNode {
  if (error instanceof ApiError && error.status === 401) {
    return <p className="error">Wrong email or password.</p>;
  }
  if (error instanceof ApiError && error.status === 429) {
    return <p className="error">Too many attempts. Try again in {minutes(error.retryAfter)}.</p>;
  }
  return <Failure error={error} />;
}

/**
 * Starts a login with a provider: a form posting to `loginUrl`, never a link, so that no other
 * site can start one.
 */
export function ProviderLogin({
  loginUrl,
  fields,
  className = "button",
  children,
}: {
  loginUrl: string;
  fields: Readonly<Record<string, string>>;
  className?: string;
  children: ReactNode;
}) {
  return (
    <form method="post" action={loginUrl}>
      {Object.entries(fields).map(([name, value]) => (
        <input key={name} type="hidden" name={name} value={value} />
      ))}
      <button type="submit" className={className}>
        {children}
      </button>
    </form>
  );
}

/**
 * Where a person signs in: with their email and password, or through a login provider, which
 * joins the workspace of `invitation` once signed in. `children` show above both, such as the
 * workspace an invitation joins, so that choosing a provider confirms it.
 */
export function Login({
  invitation,
  title = "Log in",
  children,
}: {
  invitation?: string;
  title?: string;
  children?: ReactNode;
} = {}) {
  const session = useSession();
  const location = useLocation();
  const navigate = useNavigate();
  const logIn = useLogIn();
  const emailId = useId();
  const passwordId = useId();
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");
  const providerError = loginError(new URLSearchParams(location.search).get("error"));
  const providers = session.data?.providers ?? [];
  const returnTo = location.pathname === "/login" ? "/" : `${location.pathname}${location.search}`;
  const fields = invitation ? { returnTo, invitation } : { returnTo };

  const submit = (event: FormEvent) => {
    event.preventDefault();
    logIn.mutate(
      { email, password },
      {
        onSuccess: () => {
          if (location.pathname === "/login") void navigate("/", { replace: true });
        },
      },
    );
  };

  return (
    <Gate title={title}>
      {children}
      {providerError ? (
        <p className="error" role="alert">
          {providerError}
        </p>
      ) : null}
      <form className="stack" onSubmit={submit}>
        <div className="field">
          <label htmlFor={emailId}>Email</label>
          <input
            id={emailId}
            type="email"
            autoComplete="username"
            required
            value={email}
            onChange={(event) => setEmail(event.target.value)}
          />
        </div>
        <div className="field">
          <label htmlFor={passwordId}>Password</label>
          <input
            id={passwordId}
            type="password"
            autoComplete="current-password"
            required
            value={password}
            onChange={(event) => setPassword(event.target.value)}
          />
        </div>
        {logIn.error ? logInFailure(logIn.error) : null}
        <button type="submit" className="button primary" disabled={logIn.isPending}>
          Log in
        </button>
      </form>
      {providers.length > 0 ? (
        <ul className="plain-list stack" aria-label="Login providers">
          {providers.map((provider) => (
            <li key={provider.id}>
              <ProviderLogin loginUrl={provider.loginUrl} fields={fields}>
                Continue with {provider.name}
              </ProviderLogin>
            </li>
          ))}
        </ul>
      ) : null}
      <p className="meta">No account? Ask an admin of this instance for an invitation link.</p>
    </Gate>
  );
}
