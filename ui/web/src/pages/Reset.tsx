import { type FormEvent, useId, useState } from "react";
import { useNavigate } from "react-router";
import { useChangePassword } from "../api/accounts";
import { Gate, InvalidLink, isInvalidLink, useLinkSecret } from "../components/Login";
import { Failure } from "../components/states";
import { MIN_PASSWORD } from "./Invite";

/** Sets a new password from a reset link, `/reset#<secret>`. */
export function Reset() {
  const resetToken = useLinkSecret();
  const navigate = useNavigate();
  const change = useChangePassword();
  const passwordId = useId();
  const passwordHint = useId();
  const [password, setPassword] = useState("");

  if (resetToken === "" || isInvalidLink(change.error)) return <InvalidLink />;

  const submit = (event: FormEvent) => {
    event.preventDefault();
    change.mutate(
      { resetToken, password },
      { onSuccess: () => void navigate("/", { replace: true }) },
    );
  };

  return (
    <Gate title="Choose a new password">
      <form className="stack" onSubmit={submit}>
        <div className="field">
          <label htmlFor={passwordId}>Password</label>
          <input
            id={passwordId}
            type="password"
            autoComplete="new-password"
            required
            minLength={MIN_PASSWORD}
            aria-describedby={passwordHint}
            value={password}
            onChange={(event) => setPassword(event.target.value)}
          />
          <span id={passwordHint} className="meta">
            {MIN_PASSWORD} characters or more. Saving logs you out everywhere else, revokes your API
            tokens and unlinks your login providers.
          </span>
        </div>
        {change.error ? <Failure error={change.error} /> : null}
        <button type="submit" className="button primary" disabled={change.isPending}>
          Save password
        </button>
      </form>
    </Gate>
  );
}
