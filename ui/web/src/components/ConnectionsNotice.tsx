import { useForgeConnections } from "../api/connections";
import { managesWorkspace } from "../roles";
import { useWorkspace, WorkspaceLink } from "../workspace";

/** Owners and admins see when a forge connection no longer serves, or soon will not. */
export function ConnectionsNotice() {
  const { role } = useWorkspace();
  const manages = managesWorkspace(role);
  const { data: connections } = useForgeConnections(manages);
  if (!manages || connections === undefined) return null;
  const unusable = connections.filter((connection) => connection.unusableReason);
  const expiring = connections.filter(
    (connection) => !connection.unusableReason && connection.expiresWithinDays != null,
  );
  if (unusable.length === 0 && expiring.length === 0) return null;
  const names = (list: typeof connections) => list.map((connection) => connection.name).join(", ");
  return (
    <p className="box notice" role="status">
      {unusable.length > 0 ? <>Unusable forge connections: {names(unusable)}. </> : null}
      {expiring.length > 0 ? <>Tokens expiring soon: {names(expiring)}. </> : null}
      <WorkspaceLink to="/connections">Open Forge connections</WorkspaceLink>
    </p>
  );
}
