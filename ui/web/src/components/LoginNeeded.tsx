import { useLocation } from "react-router";
import { loginHref } from "../api/auth";
import { useSession } from "../api/queries";
import type { ProjectResponse } from "../api/types";
import { forgeLabel } from "./Login";

/** The forges of a mixed project the person has not logged in to, which hide its other repositories. */
export function LoginNeeded({ project }: { project: ProjectResponse | undefined }) {
  const { data: session } = useSession();
  const location = useLocation();
  if (project === undefined || project.loginNeeded.length === 0) return null;
  return (
    <div className="banner row" role="note">
      <span>Some repositories of {project.name} stay hidden until you log in:</span>
      {project.loginNeeded.map((forgeId) => {
        const forge = session?.forges.find((f) => f.id === forgeId);
        return forge?.loginUrl ? (
          <a key={forgeId} href={loginHref(forge.loginUrl, location)}>
            Log in with {forgeLabel(forge)}
          </a>
        ) : (
          <span key={forgeId} className="mono">
            {forgeId}
          </span>
        );
      })}
    </div>
  );
}
