import { useWorkspace } from "../workspace";

/** The workspace a page shows, and its project when there are several, above its title. */
export function Eyebrow({ project }: { project?: string | undefined }) {
  const { name } = useWorkspace();
  return (
    <span className="meta">
      {name}
      {project ? ` / ${project}` : ""}
    </span>
  );
}
