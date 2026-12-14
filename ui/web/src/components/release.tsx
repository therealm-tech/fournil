import type { ReleaseResponse, ReleaseStateResponse } from "../api/types";
import { Chip } from "./chips";
import { Markdown } from "./Markdown";

const STATES: Record<ReleaseStateResponse, { label: string; tone: "run" | "person" | "done" }> = {
  preparing: { label: "preparing", tone: "run" },
  awaiting_merge: { label: "to merge", tone: "person" },
  stuck: { label: "stuck", tone: "person" },
  published: { label: "published", tone: "done" },
};

export function ReleaseStateChip({ state }: { state: ReleaseStateResponse }) {
  return <Chip tone={STATES[state].tone}>{STATES[state].label}</Chip>;
}

/** Who wrote the note the release pull request opened with. */
export function NoteSource({ release }: { release: ReleaseResponse }) {
  switch (release.noteSource) {
    case "releaser":
      return <span className="meta">Note by the releaser, checked against its pull requests</span>;
    case "titles":
      return (
        <span className="meta text">
          Pull requests by title: the releaser's note was set aside
          {release.noteReason ? ` (${release.noteReason})` : ""}
        </span>
      );
    default:
      return null;
  }
}

/** The note as it stands: in the release pull request until it merges, then the published one. */
export function ReleaseNote({ release }: { release: ReleaseResponse }) {
  if (release.notes) return <Markdown text={release.notes} />;
  if (release.state === "awaiting_merge") {
    return <span className="meta">No note read from the pull request.</span>;
  }
  return null;
}
