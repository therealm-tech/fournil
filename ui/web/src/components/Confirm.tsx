import { type ReactNode, useState } from "react";

interface ConfirmProps {
  /** The action's verb, on the button that asks and on the one that confirms. */
  label: string;
  question: string;
  /** The consequence the person accepts. */
  children?: ReactNode;
  pending: boolean;
  onConfirm: () => void;
}

/** A destructive action's button, which asks its question in place before acting. */
export function Confirm({ label, question, children, pending, onConfirm }: ConfirmProps) {
  const [asking, setAsking] = useState(false);
  if (!asking) {
    return (
      <button type="button" className="button small" onClick={() => setAsking(true)}>
        {label}
      </button>
    );
  }
  return (
    <fieldset className="confirm">
      <legend>{question}</legend>
      {children}
      <span className="row">
        <button
          type="button"
          className="button small danger"
          disabled={pending}
          onClick={() => {
            setAsking(false);
            onConfirm();
          }}
        >
          {label}
        </button>
        <button type="button" className="button small" onClick={() => setAsking(false)}>
          Cancel
        </button>
      </span>
    </fieldset>
  );
}
