import { useLocation, useNavigate } from "react-router";
import { WorkspaceLink } from "../workspace";

/**
 * React Router's browser history numbers its entries in `history.state.idx`, from 0 where the
 * app was opened, and keeps the number on a replace: `location.key` alone would count a
 * renamed workspace's new address as a page to go back to, and leave the app.
 */
function cameFromThisApp(): boolean {
  const state: unknown = window.history.state;
  return (
    typeof state === "object" &&
    state !== null &&
    "idx" in state &&
    typeof state.idx === "number" &&
    state.idx > 0
  );
}

interface BackLinkProps {
  /** The view above this one, for a page opened from outside the app. */
  parent: string;
  parentLabel: string;
}

/** Back to the view the user came from, or to the view above this one. */
export function BackLink({ parent, parentLabel }: BackLinkProps) {
  const navigate = useNavigate();
  // Renders again on each navigation, which changes `history.state`.
  useLocation();
  const back = cameFromThisApp();
  return (
    <WorkspaceLink
      className="back"
      to={parent}
      onClick={(event) => {
        if (!back) return;
        event.preventDefault();
        navigate(-1);
      }}
    >
      <svg
        width="12"
        height="12"
        viewBox="0 0 12 12"
        aria-hidden="true"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.6"
        strokeLinecap="round"
        strokeLinejoin="round"
      >
        <path d="M7.5 2.5L4 6l3.5 3.5" />
      </svg>
      {back ? "Back" : parentLabel}
    </WorkspaceLink>
  );
}
