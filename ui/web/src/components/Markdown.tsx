/**
 * The Markdown of a release note, which agents and people wrote: headings, lists, paragraphs,
 * `code`, **bold** and links, built as React elements and never as HTML, so whatever markup the
 * text holds shows as text. Only `http` and `https` links become links.
 */

/** Each part carries where it starts in the note, which keys it among its siblings. */
type Inline = { at: number } & (
  | { kind: "text"; text: string }
  | { kind: "code"; text: string }
  | { kind: "strong"; text: string }
  | { kind: "link"; text: string; href: string }
);

interface Item {
  at: number;
  inlines: Inline[];
}

type Block = { at: number } & (
  | { kind: "heading"; inlines: Inline[] }
  | { kind: "list"; items: Item[] }
  | { kind: "paragraph"; inlines: Inline[] }
);

const INLINE =
  /\[([^\]]+)\]\(([^)\s]+)\)|`([^`]+)`|\*\*([^*]+)\*\*|(https?:\/\/[^\s<>()]+[^\s<>().,;:!?])/g;
const PULL_REQUEST = /\/(?:pull|merge_requests)\/(\d+)\/?$/;

function safeHref(url: string): string | undefined {
  try {
    const parsed = new URL(url);
    return parsed.protocol === "http:" || parsed.protocol === "https:" ? parsed.href : undefined;
  } catch {
    return undefined;
  }
}

/** A bare link to a pull request reads as its number, as the forge writes it. */
function label(url: string): string {
  const number = PULL_REQUEST.exec(url)?.[1];
  return number ? `#${number}` : url;
}

function inlines(text: string): Inline[] {
  const parts: Inline[] = [];
  let last = 0;
  const plain = (at: number, text: string): Inline => ({ at, kind: "text", text });
  for (const match of text.matchAll(INLINE)) {
    const [whole, linkText, linkUrl, code, strong, bare] = match;
    const at = match.index;
    if (at > last) parts.push(plain(last, text.slice(last, at)));
    last = at + whole.length;
    if (linkText !== undefined && linkUrl !== undefined) {
      const href = safeHref(linkUrl);
      parts.push(href ? { at, kind: "link", text: linkText, href } : plain(at, linkText));
    } else if (code !== undefined) {
      parts.push({ at, kind: "code", text: code });
    } else if (strong !== undefined) {
      parts.push({ at, kind: "strong", text: strong });
    } else if (bare !== undefined) {
      const href = safeHref(bare);
      parts.push(href ? { at, kind: "link", text: label(bare), href } : plain(at, bare));
    }
  }
  if (last < text.length) parts.push(plain(last, text.slice(last)));
  return parts;
}

interface Line {
  at: number;
  text: string;
}

export function parse(markdown: string): Block[] {
  const blocks: Block[] = [];
  let paragraph: Line[] = [];
  let list: Line[] = [];
  const flush = () => {
    const [first] = paragraph;
    if (first) {
      const text = paragraph.map((l) => l.text).join(" ");
      blocks.push({ at: first.at, kind: "paragraph", inlines: inlines(text) });
      paragraph = [];
    }
    const [head] = list;
    if (head) {
      const items = list.map((l) => ({ at: l.at, inlines: inlines(l.text) }));
      blocks.push({ at: head.at, kind: "list", items });
      list = [];
    }
  };
  const lines = markdown.replace(/\r\n/g, "\n").split("\n");
  lines.forEach((raw, at) => {
    const line = raw.trim();
    const heading = /^#{1,6}\s+(.*)$/.exec(line);
    const item = /^[-*+]\s+(.*)$/.exec(line);
    const last = list.at(-1);
    if (line === "") {
      flush();
    } else if (heading) {
      flush();
      blocks.push({ at, kind: "heading", inlines: inlines(heading[1] ?? "") });
    } else if (item) {
      if (paragraph.length > 0) flush();
      list.push({ at, text: item[1] ?? "" });
    } else if (last && raw.startsWith(" ")) {
      last.text += ` ${line}`;
    } else {
      if (list.length > 0) flush();
      paragraph.push({ at, text: line });
    }
  });
  flush();
  return blocks;
}

function InlinePart({ part }: { part: Inline }) {
  switch (part.kind) {
    case "text":
      return <>{part.text}</>;
    case "code":
      return <code className="mono">{part.text}</code>;
    case "strong":
      return <strong>{part.text}</strong>;
    case "link":
      return (
        <a href={part.href} rel="noreferrer">
          {part.text}
        </a>
      );
  }
}

function Inlines({ parts }: { parts: Inline[] }) {
  return parts.map((part) => <InlinePart key={part.at} part={part} />);
}

function BlockPart({ block }: { block: Block }) {
  switch (block.kind) {
    case "heading":
      return (
        <h3>
          <Inlines parts={block.inlines} />
        </h3>
      );
    case "list":
      return (
        <ul>
          {block.items.map((item) => (
            <li key={item.at}>
              <Inlines parts={item.inlines} />
            </li>
          ))}
        </ul>
      );
    case "paragraph":
      return (
        <p>
          <Inlines parts={block.inlines} />
        </p>
      );
  }
}

export function Markdown({ text }: { text: string }) {
  return (
    <div className="markdown">
      {parse(text).map((block) => (
        <BlockPart key={block.at} block={block} />
      ))}
    </div>
  );
}
