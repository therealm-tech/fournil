import { useCallback } from "react";
import { useSearchParams } from "react-router";

type Patch = Record<string, string | undefined>;

/** The page's filters, kept in its URL so that every view is a link. */
export function useFilters() {
  const [params, setParams] = useSearchParams();

  const get = useCallback(
    (name: string): string | undefined => params.get(name) || undefined,
    [params],
  );

  const set = useCallback(
    (patch: Patch) => {
      setParams(
        (current) => {
          const next = new URLSearchParams(current);
          for (const [name, value] of Object.entries(patch)) {
            if (value === undefined || value === "") next.delete(name);
            else next.set(name, value);
          }
          return next;
        },
        { replace: true },
      );
    },
    [setParams],
  );

  return { params, get, set };
}

/** A comma-separated list, as the API takes repository ids. */
export function splitList(value: string | undefined): string[] {
  return value ? value.split(",").filter(Boolean) : [];
}

export function joinList(values: string[]): string | undefined {
  return values.length > 0 ? values.join(",") : undefined;
}

/** A path with the query a link keeps, such as the project. */
export function href(path: string, query: Record<string, string | undefined>): string {
  const params = new URLSearchParams();
  for (const [name, value] of Object.entries(query)) {
    if (value) params.set(name, value);
  }
  const search = params.toString();
  return search ? `${path}?${search}` : path;
}
