import { useSyncExternalStore } from "react";

/** Set once an API call answers 401: the UI then shows where to log in. */
let loggedOut = false;
const listeners = new Set<() => void>();

function setLoggedOut(value: boolean): void {
  if (loggedOut !== value) {
    loggedOut = value;
    for (const listener of listeners) listener();
  }
}

export function markLoggedOut(): void {
  setLoggedOut(true);
}

export function resetAuth(): void {
  setLoggedOut(false);
}

export function useLoggedOut(): boolean {
  return useSyncExternalStore(
    (listener) => {
      listeners.add(listener);
      return () => listeners.delete(listener);
    },
    () => loggedOut,
  );
}

/** The provider's login page, coming back to where the person is now. */
export function loginHref(
  loginUrl: string,
  location: { pathname: string; search: string },
): string {
  const url = new URL(loginUrl, window.location.origin);
  url.searchParams.set("returnTo", `${location.pathname}${location.search}`);
  return url.origin === window.location.origin ? `${url.pathname}${url.search}` : url.toString();
}

/** The provider's login page, linking its account to the signed-in one. */
export function linkHref(loginUrl: string): string {
  const url = new URL(loginUrl, window.location.origin);
  url.searchParams.set("link", "true");
  url.searchParams.set("returnTo", "/account");
  return url.origin === window.location.origin ? `${url.pathname}${url.search}` : url.toString();
}

/** What a provider login that failed says, by the `error` it came back with. */
export const LOGIN_ERRORS: Readonly<Record<string, string>> = {
  "not-allowed": "This email isn't allowed on this instance. Ask the person who runs it to add it.",
  "email-taken":
    "This email already has a Fournil account. Log in with it, then link the provider from Account.",
  "identity-taken": "This account is already linked to another Fournil account. Nothing changed.",
  "no-verified-email": "The provider has no verified email for this account.",
  "provider-failed": "The provider refused the login or did not answer. Try again.",
  "start-again": "The login expired. Start again.",
  deactivated: "This account is disabled.",
  "session-required": "Log in, then link again.",
  unavailable: "Fournil cannot reach its database. Try again later.",
};

export function loginError(code: string | null): string | undefined {
  if (code === null) return undefined;
  return LOGIN_ERRORS[code] ?? LOGIN_ERRORS["provider-failed"];
}
