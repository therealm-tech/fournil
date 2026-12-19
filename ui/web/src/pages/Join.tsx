import { useEffect, useRef, useState } from "react";
import { useNavigate } from "react-router";
import { useSession } from "../api/queries";
import { useJoinWorkspace } from "../api/workspaces";
import { Gate, InvalidLink, isInvalidLink, Login, useLinkSecret } from "../components/Login";
import { Failure, Loading } from "../components/states";
import { workspaceHome } from "../workspace";

/**
 * Keeps the link's secret for the length of a sign-in, which may go through a login provider
 * and come back to `/join` without it.
 */
const PENDING = "fournil.join";

function usePendingSecret(): string {
  const fromLink = useLinkSecret();
  const [secret] = useState(() => fromLink || window.sessionStorage.getItem(PENDING) || "");
  useEffect(() => {
    if (secret) window.sessionStorage.setItem(PENDING, secret);
  }, [secret]);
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
      onSettled: () => window.sessionStorage.removeItem(PENDING),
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
  if (!session.data.user) return <Login />;
  return <Joining secret={secret} />;
}
