import { managesWorkspace } from "../roles";
import { useWorkspace, WorkspaceLink } from "../workspace";

/** Why no ticket of the workspace moves: its defaults lack a model for some role. */
export function NoDefaults() {
  const { role } = useWorkspace();
  return (
    <p className="box notice" role="status">
      {managesWorkspace(role) ? (
        <>
          Fournil starts no work until the defaults set a model for every role.{" "}
          <WorkspaceLink to="/profiles">Set them in Profiles</WorkspaceLink>
        </>
      ) : (
        "Fournil starts no work until an owner or admin sets the default models."
      )}
    </p>
  );
}
