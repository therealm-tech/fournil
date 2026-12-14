import type { ReactNode } from "react";

interface StatProps {
  label: string;
  value: ReactNode;
  /** What the value is out of, beside it. */
  of?: ReactNode;
  /** From 0 to 1, drawn as a bar under the value. */
  ratio?: number | undefined;
  tone?: "ship" | "run";
}

export function Stat({ label, value, of, ratio, tone }: StatProps) {
  return (
    <div className="stat">
      <dt className="meta">{label}</dt>
      <dd>
        {value} {of !== undefined && <span className="meta-l">{of}</span>}
      </dd>
      {ratio !== undefined && (
        <div className={`bar ${tone ?? ""}`} aria-hidden="true">
          <div style={{ width: `${Math.min(100, Math.round(ratio * 100))}%` }} />
        </div>
      )}
    </div>
  );
}
