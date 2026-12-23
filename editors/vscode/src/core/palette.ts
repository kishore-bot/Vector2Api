// "Search everywhere" in Vector Studio (Ctrl+K): routes, units, models, history, saved requests,
// scenarios, log lines and actions in one ranked list. Pure, so it is unit tested.

export type PaletteKind = "action" | "route" | "unit" | "model" | "history" | "saved" | "scenario" | "log";

export interface PaletteItem {
  kind: PaletteKind;
  id: string; // what the page needs to open it
  label: string;
  detail: string;
  keywords?: string; // matched, not shown
}

export interface PaletteHit {
  item: PaletteItem;
  score: number;
  ranges: Array<[number, number]>; // matched parts of the label
}

// When the scores tie, this order wins: what people look for most comes first.
const KIND_ORDER: PaletteKind[] = ["route", "action", "unit", "model", "saved", "scenario", "history", "log"];

// Where `word` is in `text`: a whole substring scores best, at the start of the text or of a word
// better still; letters in order (`ordpl` in `Orders.place`) score least. Undefined: no match.
export function matchWord(text: string, word: string): { score: number; ranges: Array<[number, number]> } | undefined {
  const hay = text.toLowerCase();
  const at = hay.indexOf(word);
  if (at >= 0) {
    const boundary = at === 0 ? 30 : /[\s./_{:-]/.test(hay[at - 1]) ? 20 : 10;
    return { score: 40 + boundary + (word.length === hay.length ? 30 : 0), ranges: [[at, at + word.length]] };
  }
  const ranges: Array<[number, number]> = [];
  let from = 0;
  for (const letter of word) {
    const found = hay.indexOf(letter, from);
    if (found < 0) {
      return undefined;
    }
    const last = ranges[ranges.length - 1];
    if (last && last[1] === found) {
      last[1] = found + 1;
    } else {
      ranges.push([found, found + 1]);
    }
    from = found + 1;
  }
  // Fewer, longer runs read as a better match.
  return { score: Math.max(1, 20 - ranges.length * 3), ranges };
}

// Every word must match the label, the detail or the keywords. A leading ">" keeps only actions.
export function rankPalette(items: PaletteItem[], query: string, limit = 60): PaletteHit[] {
  let text = query.trim();
  let only: PaletteKind | undefined;
  if (text.startsWith(">")) {
    only = "action";
    text = text.slice(1).trim();
  }
  const words = text.toLowerCase().split(/\s+/).filter((word) => word !== "");
  if (words.length === 0) {
    // Nothing typed: the actions, then the routes, in their own order.
    const wanted = only ? [only] : (["action", "route"] as PaletteKind[]);
    return wanted
      .flatMap((kind) => items.filter((item) => item.kind === kind))
      .slice(0, limit)
      .map((item) => ({ item, score: 0, ranges: [] }));
  }
  const hits: PaletteHit[] = [];
  for (const item of items) {
    if (only && item.kind !== only) {
      continue;
    }
    let score = 0;
    const ranges: Array<[number, number]> = [];
    let ok = true;
    for (const word of words) {
      const inLabel = matchWord(item.label, word);
      if (inLabel) {
        score += inLabel.score * 2;
        ranges.push(...inLabel.ranges);
        continue;
      }
      const other = matchWord(`${item.detail} ${item.keywords ?? ""}`, word);
      if (!other || other.score < 40) {
        // Letters in order only count in the label, so the detail does not drown the list.
        ok = false;
        break;
      }
      score += other.score;
    }
    if (ok) {
      // Log lines are many and long: they come after the things of the app.
      hits.push({ item, score: item.kind === "log" ? score / 2 : score, ranges: merge(ranges) });
    }
  }
  hits.sort((a, b) => b.score - a.score || KIND_ORDER.indexOf(a.item.kind) - KIND_ORDER.indexOf(b.item.kind));
  return hits.slice(0, limit);
}

function merge(ranges: Array<[number, number]>): Array<[number, number]> {
  const sorted = [...ranges].sort((a, b) => a[0] - b[0]);
  const out: Array<[number, number]> = [];
  for (const range of sorted) {
    const last = out[out.length - 1];
    if (last && range[0] <= last[1]) {
      last[1] = Math.max(last[1], range[1]);
    } else {
      out.push([range[0], range[1]]);
    }
  }
  return out;
}

// The next selected row for arrow keys, with wrap-around.
export function moveSelection(index: number, by: number, length: number): number {
  if (length === 0) {
    return -1;
  }
  return (((index + by) % length) + length) % length;
}
