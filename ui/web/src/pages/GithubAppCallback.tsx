import { useEffect, useRef } from "react";
import { useSearchParams } from "react-router";
import { useCreateForgeConnection } from "../api/connections";
import { Loading } from "../components/states";
import { takePending } from "../githubApp";
import { useWorkspace, WorkspaceLink } from "../workspace";
import { ConnectionFailure } from "./Connections";

/** Where GitHub sends the browser back with the code of the app it created. */
export function GithubAppCallback() {
  const [params] = useSearchParams();
  const { slug } = useWorkspace();
  const create = useCreateForgeConnection();
  const pending = useRef(takePending(slug, params.get("state")));
  const sent = useRef(false);
  const code = params.get("code");

  // The code turns into the app's private key within the hour: out of the address bar, it
  // stays out of the history and of a proxy's logs on a reload.
  useEffect(() => {
    window.history.replaceState(window.history.state, "", window.location.pathname);
  }, []);

  useEffect(() => {
    if (sent.current || pending.current === undefined || code === null) return;
    sent.current = true;
    create.mutate({ name: pending.current.name, kind: "githubApp", manifestCode: code });
  }, [code, create]);

  return (
    <main className="page">
      <h1>GitHub App</h1>
      {pending.current === undefined || code === null ? (
        <p className="error" role="alert">
          This page answers an app created from Forge connections in this browser. Create it again.
        </p>
      ) : create.isSuccess ? (
        <section className="box stack-l" aria-label="Created">
          <p>
            {create.data.account} is connected. Install it on the accounts whose repositories it
            reaches.
          </p>
          <span className="row">
            {create.data.installUrl ? (
              <a className="button primary" href={create.data.installUrl}>
                Install on GitHub
              </a>
            ) : null}
            <WorkspaceLink to="/connections" className="button">
              Back to Forge connections
            </WorkspaceLink>
          </span>
        </section>
      ) : create.error ? (
        <ConnectionFailure error={create.error} />
      ) : (
        <Loading />
      )}
      {create.error ? (
        <WorkspaceLink to="/connections" className="more">
          Back to Forge connections
        </WorkspaceLink>
      ) : null}
    </main>
  );
}
