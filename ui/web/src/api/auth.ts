import { useSyncExternalStore } from "react";

/** Set once an API call answers 401: the UI then shows where to log in. */
let loggedOut = false;
const listeners = new Set<() => void>();

export function markLoggedOut(): void {
  if (!loggedOut) {
    loggedOut = true;
    for (const listener of listeners) listener();
  }
}

export function resetAuth(): void {
  loggedOut = false;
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

/** The forge's login page, coming back to where the person is now. */
export function loginHref(
  loginUrl: string,
  location: { pathname: string; search: string },
): string {
  const url = new URL(loginUrl, window.location.origin);
  url.searchParams.set("returnTo", `${location.pathname}${location.search}`);
  return url.origin === window.location.origin ? `${url.pathname}${url.search}` : url.toString();
}
