import { type FormEvent, useId, useState } from "react";
import { useNavigate } from "react-router";
import { useCreateAccount } from "../api/accounts";
import { ApiError } from "../api/client";
import { Gate, InvalidLink, isInvalidLink, useLinkSecret } from "../components/Login";
import { Failure } from "../components/states";

export const MIN_PASSWORD = 12;

/** Creates the account of an invitation link, `/invite#<secret>`. */
export function Invite() {
  const invitation = useLinkSecret();
  const navigate = useNavigate();
  const create = useCreateAccount();
  const emailId = useId();
  const emailHint = useId();
  const passwordId = useId();
  const passwordHint = useId();
  const [email, setEmail] = useState("");
  const [password, setPassword] = useState("");

  if (invitation === "" || isInvalidLink(create.error)) return <InvalidLink />;

  const submit = (event: FormEvent) => {
    event.preventDefault();
    create.mutate(
      { invitation, email, password },
      { onSuccess: () => void navigate("/", { replace: true }) },
    );
  };

  return (
    <Gate title="Create your account">
      <form className="stack" onSubmit={submit}>
        <div className="field">
          <label htmlFor={emailId}>Email</label>
          <input
            id={emailId}
            type="email"
            autoComplete="username"
            required
            aria-describedby={emailHint}
            value={email}
            onChange={(event) => setEmail(event.target.value)}
          />
          <span id={emailHint} className="meta">
            You log in with it. Not verified: Fournil sends no mail.
          </span>
        </div>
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
            {MIN_PASSWORD} characters or more.
          </span>
        </div>
        {create.error instanceof ApiError && create.error.status === 409 ? (
          <p className="error">This email already has an account. Log in with it instead.</p>
        ) : create.error ? (
          <Failure error={create.error} />
        ) : null}
        <button type="submit" className="button primary" disabled={create.isPending}>
          Create account
        </button>
      </form>
    </Gate>
  );
}
