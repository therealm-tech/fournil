import type { ReactNode } from "react";
import { ApiError } from "../api/client";

export function Loading() {
  return (
    <p className="meta-l" aria-busy="true">
      Loading…
    </p>
  );
}

function describe(error: unknown): string {
  if (error instanceof ApiError) {
    switch (error.status) {
      case 403:
        return "Your role does not allow this.";
      case 404:
        return "Not found, or not readable with your forge accounts.";
      case 502:
        return "The forge did not answer. Reload in a moment.";
      case 501:
        return "This fournil does not serve that yet.";
      default:
        return `The API answered ${error.status}. Reload the page.`;
    }
  }
  return "The API answered something this page cannot read. Reload the page.";
}

export function Failure({ error }: { error: unknown }) {
  return (
    <p className="error" role="alert">
      {describe(error)}
    </p>
  );
}

export function Empty({ children }: { children: ReactNode }) {
  return <p className="empty">{children}</p>;
}

/** The query's error, its loading state, or its data. */
export function Loaded<Data>({
  query,
  children,
}: {
  query: { data: Data | undefined; error: unknown; isPending: boolean };
  children: (data: Data) => ReactNode;
}) {
  if (query.data !== undefined) return children(query.data);
  if (query.error) return <Failure error={query.error} />;
  return <Loading />;
}
