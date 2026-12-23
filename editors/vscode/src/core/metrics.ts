// The live strip of Vector Studio: requests per second, p99 and error rate, from the frames of
// `vector pulse --follow`. Pure, so it is unit tested.
//
// Where each number comes from:
// - requests/s: the sum of the workers' own rate (Pulse live samples).
// - error rate: Pulse always keeps a request that failed or answered 400 or more, so the failures of
//   the last minute are all there (unless more came in one second than `pulse --follow` can read: then
//   its notice says so). They are divided by the requests the workers served in that minute, counted
//   worker by worker, so a reload's new workers starting from 0 do not shrink the count.
// - p99: from the kept records of the last minute. Pulse keeps every request only with
//   [pulse] sample_every = 1; otherwise it keeps the slow and failed ones, and a p99 of those would
//   look far worse than the truth. So p99 shows only when the records cover nearly all served requests.

import type { PulseRecord } from "./types";

export const WINDOW_MS = 60_000;
const MISSED_PREFIX = "Some Pulse records were missed";
const HISTORY = 60;
const COVERAGE = 0.9;

export interface LiveSample {
  session: string;
  requests_per_second: number | null;
  served: number;
  in_flight: number;
  shed?: number;
  cpu_percent?: number | null;
  rss_bytes?: number | null;
}

export interface PulseFrame {
  version: number;
  live: LiveSample[];
  records: PulseRecord[];
  notice: string;
}

export interface Strip {
  workers: number;
  rps: number | null;
  p99Ms: number | null;
  p99Note: string; // why p99 is not shown
  errorRate: number | null; // 0..1, 5xx and failed requests
  clientErrors: number; // 4xx in the window
  errors: number;
  served: number; // in the window
  inFlight: number;
  rates: number[]; // requests/s, oldest first, for the sparkline
  notice: string;
}

export function parseFrame(line: string): PulseFrame | undefined {
  let value: unknown;
  try {
    value = JSON.parse(line);
  } catch {
    return undefined;
  }
  if (typeof value !== "object" || value === null) {
    return undefined;
  }
  const frame = value as Partial<PulseFrame>;
  if (frame.version !== 1 || !Array.isArray(frame.live) || !Array.isArray(frame.records)) {
    return undefined;
  }
  return { version: 1, live: frame.live, records: frame.records, notice: typeof frame.notice === "string" ? frame.notice : "" };
}

function failed(record: PulseRecord): boolean {
  return record.outcome !== "completed" || (record.status !== null && record.status >= 500);
}

export function percentile(values: number[], share: number): number | null {
  if (values.length === 0) {
    return null;
  }
  const sorted = [...values].sort((a, b) => a - b);
  const index = Math.min(sorted.length - 1, Math.max(0, Math.ceil(share * sorted.length) - 1));
  return sorted[index];
}

interface SessionSamples {
  bornAt: number; // when this worker was first seen
  fresh: boolean; // it started after the feed began, so it served nothing before its first sample
  samples: Array<{ at: number; total: number }>;
}

export class MetricsWindow {
  private records: Array<{ at: number; record: PulseRecord }> = [];
  // Served counts per worker session. A reload starts new workers whose counters begin at 0, so
  // the requests of each worker are counted on its own, and the old worker's stay in the minute
  // together with its failed requests.
  private sessions = new Map<string, SessionSamples>();
  private known = new Set<string>(); // every worker seen since the feed began
  private startedAt: number | undefined;
  private missedAt: number | undefined; // when the feed last said records were missed
  private lastAt = 0;
  private rates: number[] = [];
  private last: LiveSample[] = [];
  private notice = "";

  add(frame: PulseFrame, now = Date.now()): void {
    this.notice = frame.notice === "busy" ? this.notice : frame.notice;
    if (frame.notice === "busy") {
      return; // the store was busy: this frame holds nothing
    }
    this.startedAt ??= now;
    this.lastAt = now;
    if (frame.notice.startsWith(MISSED_PREFIX)) {
      this.missedAt = now;
    }
    this.last = frame.live;
    for (const record of frame.records) {
      this.records.push({ at: now, record });
    }
    if (frame.live.length > 0) {
      for (const worker of frame.live) {
        let entry = this.sessions.get(worker.session);
        if (!entry) {
          // Fresh only when never seen before: a worker that skipped a heartbeat is not new.
          entry = { bornAt: now, fresh: now > this.startedAt && !this.known.has(worker.session), samples: [] };
          this.sessions.set(worker.session, entry);
          this.known.add(worker.session);
        }
        entry.samples.push({ at: now, total: worker.served ?? 0 });
      }
      this.rates.push(sum(frame.live.map((worker) => worker.requests_per_second)) ?? 0);
      if (this.rates.length > HISTORY) {
        this.rates.shift();
      }
    } else {
      // No worker now (stopped, or between a stop and a start): the minute's counts stay with their
      // records, and age out with them.
      this.rates = [];
    }
    const from = now - WINDOW_MS;
    this.records = this.records.filter((item) => item.at >= from);
    for (const [session, entry] of this.sessions) {
      entry.samples = entry.samples.filter((item) => item.at >= from);
      if (entry.samples.length === 0) {
        this.sessions.delete(session);
      }
    }
  }

  clear(): void {
    this.records = [];
    this.sessions.clear();
    this.known.clear();
    this.startedAt = undefined;
    this.missedAt = undefined;
    this.rates = [];
    this.last = [];
  }

  /** Requests served in the window, summed worker by worker. */
  private servedInWindow(): number {
    let total = 0;
    for (const entry of this.sessions.values()) {
      const first = entry.samples[0];
      const latest = entry.samples[entry.samples.length - 1];
      // A worker born inside the window (its first sample is still here) started at 0; an older one
      // counts from its first sample in the window.
      const base = entry.fresh && first.at === entry.bornAt ? 0 : first.total;
      total += Math.max(0, latest.total - base);
    }
    return total;
  }

  strip(): Strip {
    const records = this.records.map((item) => item.record);
    const workers = this.last.length;
    const served = this.servedInWindow();
    const errors = records.filter(failed).length;
    const clientErrors = records.filter((record) => !failed(record) && record.status !== null && record.status >= 400).length;
    let p99Ms: number | null = null;
    let p99Note = "";
    if (records.length === 0) {
      p99Note = "No requests in the last minute.";
    } else if (served > 0 && records.length < served * COVERAGE) {
      p99Note = this.missedAt !== undefined && this.lastAt - this.missedAt < WINDOW_MS
        ? "Some Pulse records of the last minute were missed: more came than the store keeps. Raise [pulse] retention."
        : "Pulse keeps only some requests. For p99 set [pulse] sample_every = 1.";
    } else {
      p99Ms = percentile(records.map((record) => record.duration_ns / 1e6), 0.99);
    }
    return {
      workers,
      rps: workers === 0 ? null : sum(this.last.map((worker) => worker.requests_per_second)),
      p99Ms,
      p99Note,
      errorRate: served > 0 ? Math.min(1, errors / served) : records.length > 0 ? errors / records.length : null,
      clientErrors,
      errors,
      served,
      inFlight: this.last.reduce((total, worker) => total + (worker.in_flight ?? 0), 0),
      rates: [...this.rates],
      notice: this.notice,
    };
  }
}

function sum(values: Array<number | null | undefined>): number | null {
  const known = values.filter((value): value is number => typeof value === "number");
  return known.length === 0 ? null : known.reduce((total, value) => total + value, 0);
}
