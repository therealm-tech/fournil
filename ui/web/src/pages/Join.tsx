import { useEffect, useRef, useState } from "react";
import { useNavigate } from "react-router";
import { useSession } from "../api/queries";
import { useJoinWorkspace } from "../api/workspaces";
import { Gate, InvalidLink, isInvalidLink, Login, useLinkSecret } from "../components/Login";
import { Failure, Loading } from "../components/states";
import { workspaceHome } from "../workspace";

/**
 * A login provider signs people in on its own site and sends them back to `/join` without the
 * link's secret, which `keep` holds in the tab meanwhile. It lasts as long as the server's
 * login (10 minutes) and is read once, so a tab left mid-login cannot join for whoever signs in
 * next.
 */
const PENDING = "fournil.join";
const PENDING_LIFETIME_MS = 10 * 60_000;

function keep(secret: string): void {
  window.sessionStorage.setItem(
    PENDING,
    JSON.stringify({ secret, until: Date.now() + PENDING_LIFETIME_MS }),
  );
}

function kept(): string {
  try {
    const { secret, until } = JSON.parse(window.sessionStorage.getItem(PENDING) ?? "null") ?? {};
    return typeof secret === "string" && typeof until === "number" && until > Date.now()
      ? secret
      : "";
  } catch {
    return "";
  }
}

function usePendingSecret(): string {
  const fromLink = useLinkSecret();
  const [secret] = useState(() => fromLink || kept());
  useEffect(() => window.sessionStorage.removeItem(PENDING), []);
  return secret;
}

function Joining({ secret }: { secret: string }) {
  const join = useJoinWorkspace();
  const navigate = useNavigate();
  const sent = useRef(false);

  useEffect(() => {
    if (sent.current) return;
    sent.current = true;
    join.mutate(secret, {
      onSuccess: (workspace) => void navigate(workspaceHome(workspace.slug), { replace: true }),
    });
  }, [join, secret, navigate]);

  if (isInvalidLink(join.error)) {
    return (
      <InvalidLink>
        <p>Ask an owner or an admin of the workspace for a new one.</p>
      </InvalidLink>
    );
  }
  return (
    <Gate title="Joining the workspace">
      {join.error ? <Failure error={join.error} /> : <Loading />}
    </Gate>
  );
}

/** Joins the workspace of a member invitation link, `/join#<secret>`, signing in first. */
export function Join() {
  const secret = usePendingSecret();
  const session = useSession();
  if (secret === "") {
    return (
      <InvalidLink>
        <p>Ask an owner or an admin of the workspace for a new one.</p>
      </InvalidLink>
    );
  }
  if (session.data === undefined) {
    return (
      <Gate title="Join a workspace">
        {session.error ? <Failure error={session.error} /> : <Loading />}
      </Gate>
    );
  }
  if (!session.data.user) return <Login onProvider={() => keep(secret)} />;
  return <Joining secret={secret} />;
}
