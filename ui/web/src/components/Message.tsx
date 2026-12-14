import type { ReactNode } from "react";

function Arrow({ out }: { out: boolean }) {
  return (
    <svg
      width="14"
      height="14"
      viewBox="0 0 14 14"
      aria-hidden="true"
      fill="none"
      stroke="currentColor"
      strokeWidth="1.6"
      strokeLinecap="round"
      strokeLinejoin="round"
    >
      <path d={out ? "M4 10L10 4M5 4h5v5" : "M10 4L4 10M9 10H4V5"} />
    </svg>
  );
}

/**
 * Words an agent or a stranger wrote: always text, never markup. `out` is what the page's own
 * ticket sent, the rest what it received.
 */
export function Message({ out, head, text }: { out: boolean; head: ReactNode; text: string }) {
  return (
    <div className={`msg ${out ? "out" : ""}`}>
      <div className="msg-head">
        <Arrow out={out} />
        <span>{head}</span>
        {!out && <span className="untrusted">untrusted</span>}
      </div>
      <p className="msg-body">{text}</p>
    </div>
  );
}
