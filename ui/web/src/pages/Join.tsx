import { useEffect, useRef } from "react";
import { useLocation, useNavigate } from "react-router";
import { useSession } from "../api/queries";
import { useJoinWorkspace } from "../api/workspaces";
import { Gate, InvalidLink, isInvalidLink, Login, useLinkSecret } from "../components/Login";
import { Failure, Loading } from "../components/states";
import { workspaceHome } from "../workspace";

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

/**
 * Joins the workspace of a member invitation link, `/join#<secret>`, signing in first. A login
 * provider's sign-in joins on the server and comes back here only with `?error=`.
 */
export function Join() {
  const secret = useLinkSecret();
  const session = useSession();
  const error = new URLSearchParams(useLocation().search).get("error");
  if (error === "unavailable") {
    return (
      <Gate title="Join a workspace">
        <p className="error" role="alert">
          Joining failed. Open the link again.
        </p>
      </Gate>
    );
  }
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
  if (!session.data.user) return <Login invitation={secret} />;
  return <Joining secret={secret} />;
}
