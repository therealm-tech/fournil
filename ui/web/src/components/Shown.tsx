import { type ReactNode, useState } from "react";

/** A secret Fournil shows once and keeps only the hash of: a token or a link, with a copy button. */
export function Shown({
  label,
  secret,
  children,
}: {
  label: string;
  secret: string;
  children?: ReactNode;
}) {
  const [copied, setCopied] = useState(false);
  const copy = async () => {
    await navigator.clipboard?.writeText(secret);
    setCopied(true);
  };
  return (
    <section className="box stack" aria-label={label}>
      <p>Shown once: Fournil keeps only its hash.</p>
      <div className="row">
        <input
          className="token-input"
          aria-label={label}
          readOnly
          value={secret}
          onFocus={(event) => event.currentTarget.select()}
        />
        <button type="button" className="button small" onClick={copy}>
          {copied ? "Copied" : "Copy"}
        </button>
      </div>
      {children}
    </section>
  );
}
