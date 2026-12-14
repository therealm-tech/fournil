/** Stands in for the browser's EventSource, which jsdom lacks: a test sends the updates. */
export class FakeEventSource extends EventTarget {
  static instances: FakeEventSource[] = [];

  onopen: ((event: Event) => void) | null = null;
  onerror: ((event: Event) => void) | null = null;
  closed = false;

  constructor(readonly url: string) {
    super();
    FakeEventSource.instances.push(this);
  }

  /** The stream the page opened last, still open. */
  static current(): FakeEventSource {
    const open = FakeEventSource.instances.filter((source) => !source.closed);
    const last = open[open.length - 1];
    if (last === undefined) throw new Error("no update stream is open");
    return last;
  }

  open(): void {
    this.onopen?.(new Event("open"));
  }

  /** Sends one update, its `kind` as the event's name and the rest as its data. */
  send(kind: string, data: unknown): void {
    this.dispatchEvent(new MessageEvent(kind, { data: JSON.stringify(data) }));
  }

  close(): void {
    this.closed = true;
  }
}
