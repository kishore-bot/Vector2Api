import { PulseRecord, PulseSpan } from "./types";

// Reads one Pulse record for the Studio tabs. Pulse keeps no SQL text, only the time
// of each database span and its slow-query events, so the SQL tab shows those.
// Spans can nest (an endpoint holds its database calls), so timing rows may add up to more than the call.

const NS_PER_MS = 1_000_000;

export interface TimingRow {
  kind: string;
  ms: number;
  count: number;
}

export interface TraceRow {
  depth: number;
  kind: string;
  startMs: number;
  ms: number;
}

export interface EventRow {
  kind: string;
  atMs: number;
  where: string;
}

export function ms(nanoseconds: number): number {
  return nanoseconds / NS_PER_MS;
}

export function timingRows(record: PulseRecord): TimingRow[] {
  const totals = new Map<string, TimingRow>();
  for (const span of record.spans) {
    const row = totals.get(span.kind) ?? { kind: span.kind, ms: 0, count: 0 };
    row.ms += ms(span.duration_ns);
    row.count += 1;
    totals.set(span.kind, row);
  }
  return [...totals.values()].sort((a, b) => b.ms - a.ms);
}

// Database spans, and the slow-query events of the same request.
export function sqlRows(record: PulseRecord): Array<{ ms: number; slow: boolean; startMs: number }> {
  const rows = record.spans
    .filter((span) => span.kind === "database")
    .map((span) => ({ ms: ms(span.duration_ns), slow: false, startMs: ms(span.start_ns) }));
  for (const event of record.events) {
    if (event.kind === "slow_query") {
      rows.push({ ms: 0, slow: true, startMs: ms(event.at_ns) });
    }
  }
  return rows.sort((a, b) => a.startMs - b.startMs);
}

export function spansOfKind(record: PulseRecord, kind: string): PulseSpan[] {
  return record.spans.filter((span) => span.kind === kind).sort((a, b) => a.start_ns - b.start_ns);
}

export function eventRows(record: PulseRecord): EventRow[] {
  const spanEvents = spansOfKind(record, "event").map((span) => ({
    kind: "event",
    atMs: ms(span.start_ns),
    where: `${ms(span.duration_ns).toFixed(2)} ms`,
  }));
  const pulseEvents = record.events
    .filter((event) => event.kind !== "slow_query")
    .map((event) => ({ kind: event.kind, atMs: ms(event.at_ns), where: "" }));
  return [...spanEvents, ...pulseEvents].sort((a, b) => a.atMs - b.atMs);
}

// The span tree, in start order, with a depth for indentation. A parent that is not in the
// record counts as a root, and a cycle stops at a fixed depth, so bad data cannot hang the page.
export function traceRows(record: PulseRecord): TraceRow[] {
  const byId = new Map(record.spans.map((span) => [span.id, span]));
  const depthOf = (span: PulseSpan): number => {
    let depth = 0;
    let parent = span.parent;
    while (parent !== null && byId.has(parent) && depth < 64) {
      depth += 1;
      parent = byId.get(parent)?.parent ?? null;
    }
    return depth;
  };
  return [...record.spans]
    .sort((a, b) => a.start_ns - b.start_ns || a.id - b.id)
    .map((span) => ({
      depth: depthOf(span),
      kind: span.kind,
      startMs: ms(span.start_ns),
      ms: ms(span.duration_ns),
    }));
}

// A record's identity across sessions. Sequence numbers restart when the app restarts, so the
// session has to be part of it.
export function recordKey(record: PulseRecord): string {
  return `${record.session}:${record.sequence}:${record.id}`;
}

// The records of one route that came after the baseline, the newest one of them.
// The list is oldest first. A null baseline means the route had no record before the call,
// so any record is new. When the baseline is not in the list, nothing counts as new:
// a guess could show an older call.
export function freshRecord(records: PulseRecord[], route: string, baseline: string | null): PulseRecord | undefined {
  let start = 0;
  if (baseline !== null) {
    const index = records.findIndex((record) => recordKey(record) === baseline);
    if (index < 0) {
      return undefined;
    }
    start = index + 1;
  }
  for (let index = records.length - 1; index >= start; index--) {
    if (records[index].route === route) {
      return records[index];
    }
  }
  return undefined;
}
