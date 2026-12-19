import { useQueryClient } from "@tanstack/react-query";
import {
  createContext,
  type ReactNode,
  useCallback,
  useContext,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { logger } from "../log";
import { useWorkspace } from "../workspace";
import { withQuery, workspaceApiPath } from "./client";
import { zUpdateResponse } from "./generated/zod.gen";
import { LIVE_KEYS } from "./queries";
import type { TranscriptEntryResponse, UpdateResponse } from "./types";

type TranscriptListener = (runId: string, entry: TranscriptEntryResponse) => void;

interface Updates {
  /** Whether the stream is open. */
  connected: boolean;
  /** When the API last caught up with the event log, from the stream's heartbeats. */
  indexedAt: Date | undefined;
  /** Streams the transcript of this run too, while `follow` lasts. */
  followRun: (runId: string) => () => void;
  onTranscript: (listener: TranscriptListener) => () => void;
}

const UpdatesContext = createContext<Updates | undefined>(undefined);

/** How long a burst of events waits before the pages refetch, so that a tick refetches once. */
const SETTLE_MS = 500;

const KINDS = ["event", "transcript", "heartbeat"] as const;

function parse(kind: string, data: string): UpdateResponse | undefined {
  try {
    const parsed = zUpdateResponse.safeParse({ ...JSON.parse(data), kind });
    if (parsed.success) return parsed.data;
    logger.warn("updates.unexpected_shape", { kind, issues: parsed.error.issues });
  } catch (error) {
    logger.warn("updates.unreadable", { kind, error: String(error) });
  }
  return undefined;
}

/**
 * Follows the workspace's `GET updates`: pages refetch when its log grows, and a run's
 * transcript streams.
 */
export function UpdatesProvider({ children }: { children: ReactNode }) {
  const queryClient = useQueryClient();
  const { slug } = useWorkspace();
  const [connected, setConnected] = useState(false);
  const [indexedAt, setIndexedAt] = useState<Date>();
  const [runId, setRunId] = useState<string>();
  const listeners = useRef(new Set<TranscriptListener>());

  useEffect(() => {
    const source = new EventSource(withQuery(workspaceApiPath(slug, "updates"), { runId }));
    let settle: ReturnType<typeof setTimeout> | undefined;
    const refetch = () => {
      clearTimeout(settle);
      settle = setTimeout(() => {
        queryClient.invalidateQueries({
          predicate: (query) => (LIVE_KEYS as readonly unknown[]).includes(query.queryKey[0]),
        });
      }, SETTLE_MS);
    };
    const receive = (message: MessageEvent<string>) => {
      const update = parse(message.type, message.data);
      if (update === undefined) return;
      switch (update.kind) {
        case "event":
          setIndexedAt(new Date());
          refetch();
          break;
        case "transcript":
          for (const listener of listeners.current) listener(update.runId, update.entry);
          break;
        case "heartbeat":
          setIndexedAt(new Date(update.indexedAt));
          break;
      }
    };
    source.onopen = () => setConnected(true);
    source.onerror = () => {
      setConnected(false);
      logger.info("updates.disconnected", { slug, runId });
    };
    for (const kind of KINDS) source.addEventListener(kind, receive);
    return () => {
      clearTimeout(settle);
      source.close();
    };
  }, [queryClient, slug, runId]);

  const followRun = useCallback((id: string) => {
    setRunId(id);
    return () => setRunId((current) => (current === id ? undefined : current));
  }, []);

  const onTranscript = useCallback((listener: TranscriptListener) => {
    listeners.current.add(listener);
    return () => {
      listeners.current.delete(listener);
    };
  }, []);

  const value = useMemo(
    () => ({ connected, indexedAt, followRun, onTranscript }),
    [connected, indexedAt, followRun, onTranscript],
  );
  return <UpdatesContext value={value}>{children}</UpdatesContext>;
}

export function useUpdates(): Updates {
  const updates = useContext(UpdatesContext);
  if (updates === undefined) {
    throw new Error("useUpdates needs an UpdatesProvider");
  }
  return updates;
}

/** The entries a running run's transcript gains, as they come. */
export function useLiveTranscript(
  runId: string | undefined,
  live: boolean,
): TranscriptEntryResponse[] {
  const { followRun, onTranscript } = useUpdates();
  const [entries, setEntries] = useState<TranscriptEntryResponse[]>([]);

  useEffect(() => {
    setEntries([]);
    if (runId === undefined || !live) return;
    const unfollow = followRun(runId);
    const unsubscribe = onTranscript((from, entry) => {
      if (from === runId) setEntries((current) => [...current, entry]);
    });
    return () => {
      unsubscribe();
      unfollow();
    };
  }, [runId, live, followRun, onTranscript]);

  return entries;
}
