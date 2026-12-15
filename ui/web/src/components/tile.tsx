import type { ReactNode } from "react";

export type MeterTone = "ember" | "ok" | "alert";

/** A ratio from 0 to 1, as a thin bar. */
export function Meter({
  ratio,
  tone = "ember",
  size = "m",
}: {
  ratio: number;
  tone?: MeterTone;
  size?: "s" | "m";
}) {
  const width = `${Math.min(100, Math.max(0, Math.round(ratio * 100)))}%`;
  return (
    <span className={`meter ${size}`} aria-hidden="true">
      <span className={tone} style={{ width }} />
    </span>
  );
}

interface TileProps {
  label: string;
  value: ReactNode;
  /** What the value is out of, beside it. */
  of?: ReactNode;
  /** A bar under the value; `null` keeps its room, so that the tiles' notes line up. */
  meter?: ReactNode;
  note?: ReactNode | undefined;
  tone?: "alert" | "live" | undefined;
}

/** One key figure of a page. */
export function Tile({ label, value, of, meter, note, tone }: TileProps) {
  return (
    <div className={`tile ${tone ?? ""}`}>
      <dt className="tile-label">{label}</dt>
      <dd className="tile-value">
        {value}
        {of !== undefined && <span className="tile-of"> {of}</span>}
      </dd>
      {meter !== undefined && <dd className="tile-meter">{meter}</dd>}
      {note !== undefined && <dd className="tile-note">{note}</dd>}
    </div>
  );
}
