import { useLocation, useNavigate } from "react-router";
import { useSession } from "../api/queries";
import type { MembershipPreviewResponse } from "../api/types";
import { useJoinWorkspace, useMembershipPreview } from "../api/workspaces";
import { Gate, InvalidLink, isInvalidLink, Login, useLinkSecret } from "../components/Login";
import { Failure, Loading } from "../components/states";
import { workspaceHome } from "../workspace";

function NoLonger() {
  return (
    <InvalidLink>
      <p>Ask an owner or an admin of the workspace for a new one.</p>
    </InvalidLink>
  );
}

function title(preview: MembershipPreviewResponse): string {
  return `Join ${preview.workspaceName}`;
}

function Role({ preview }: { preview: MembershipPreviewResponse }) {
  return <p>Role: {preview.role}</p>;
}

function Joining({ secret, preview }: { secret: string; preview: MembershipPreviewResponse }) {
  const join = useJoinWorkspace();
  const navigate = useNavigate();

  if (isInvalidLink(join.error)) return <NoLonger />;
  return (
    <Gate title={title(preview)}>
      <Role preview={preview} />
      {join.error ? <Failure error={join.error} /> : null}
      <button
        type="button"
        className="button primary"
        disabled={join.isPending}
        onClick={() =>
          join.mutate(secret, {
            onSuccess: (workspace) =>
              void navigate(workspaceHome(workspace.slug), { replace: true }),
          })
        }
      >
        Join
      </button>
    </Gate>
  );
}

/**
 * Joins the workspace of a member invitation link, `/join#<secret>`, signing in first. The
 * workspace's name and the role show before anything joins: a click on *Join*, or on a login
 * provider, which joins on the server and comes back here only with `?error=`, confirms them.
 */
export function Join() {
  const secret = useLinkSecret();
  const session = useSession();
  const preview = useMembershipPreview(secret);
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
  if (secret === "" || isInvalidLink(preview.error)) return <NoLonger />;
  if (session.data === undefined || preview.data === undefined) {
    const failed = session.error ?? preview.error;
    return (
      <Gate title="Join a workspace">{failed ? <Failure error={failed} /> : <Loading />}</Gate>
    );
  }
  if (!session.data.user) {
    return (
      <Login invitation={secret} title={title(preview.data)}>
        <Role preview={preview.data} />
      </Login>
    );
  }
  return <Joining secret={secret} preview={preview.data} />;
}
