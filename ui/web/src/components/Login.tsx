import { useLocation } from "react-router";
import { loginHref } from "../api/auth";
import { useSession } from "../api/queries";
import type { ForgeResponse } from "../api/types";
import { Logo } from "./logo";
import { Empty, Failure, Loading } from "./states";

const KIND_LABELS = { github: "GitHub", gitlab: "GitLab" } as const;

export function forgeLabel(forge: ForgeResponse): string {
  return `${KIND_LABELS[forge.kind]} (${new URL(forge.url).host})`;
}

/** Where to log in, shown when the API answers that nobody is. */
export function Login() {
  const session = useSession();
  const location = useLocation();
  const forges = session.data?.forges.filter((forge) => forge.loginUrl) ?? [];
  return (
    <main className="login">
      <span className="brand">
        <Logo />
        Fournil
      </span>
      <h1>Log in</h1>
      {session.error ? (
        <Failure error={session.error} />
      ) : session.isPending ? (
        <Loading />
      ) : forges.length === 0 ? (
        <Empty>No forge has a login set up. Ask the operator for one.</Empty>
      ) : (
        <ul className="plain-list">
          {forges.map((forge) => (
            <li key={forge.id}>
              <a className="button" href={loginHref(forge.loginUrl ?? "", location)}>
                Log in with {forgeLabel(forge)}
              </a>
            </li>
          ))}
        </ul>
      )}
    </main>
  );
}
