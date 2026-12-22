import * as path from "path";
import { OperationInfo } from "./types";

// Finds which operation a line of a Python file belongs to. Pure, so it can be tested.

// The CLI reports the first decorator line of a method (inspect's co_firstlineno).
// A line counts as the operation when it is that line or up to this many lines below it.
const REACH_LINES = 4;

export function samePath(root: string, reported: string, file: string): boolean {
  const left = path.resolve(root, reported);
  const right = path.resolve(file);
  return process.platform === "win32" ? left.toLowerCase() === right.toLowerCase() : left === right;
}

// `line` is 1-based. Returns the operation whose decorator stack starts at or just above the line.
export function operationAt(
  operations: OperationInfo[],
  root: string,
  file: string,
  line: number,
): OperationInfo | undefined {
  let best: OperationInfo | undefined;
  let bestGap = Number.POSITIVE_INFINITY;
  for (const operation of operations) {
    const source = operation.source;
    if (!source || !samePath(root, source.file, file)) {
      continue;
    }
    const gap = line - source.line; // how many lines below the top decorator this line is
    if (gap >= 0 && gap <= REACH_LINES && gap < bestGap) {
      best = operation;
      bestGap = gap;
    }
  }
  return best;
}
