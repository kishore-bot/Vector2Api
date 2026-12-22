import * as path from "path";
import { OperationInfo } from "./types";

// Finds which operation a line of a Python file belongs to. Pure, so it can be tested.

const DECORATORS_ABOVE_METHOD = 4; // decorators sit at most this many lines above the method

export function samePath(root: string, reported: string, file: string): boolean {
  const left = path.resolve(root, reported);
  const right = path.resolve(file);
  return process.platform === "win32" ? left.toLowerCase() === right.toLowerCase() : left === right;
}

// `line` is 1-based. Returns the operation whose method starts at or just below the line.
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
    const gap = source.line - line; // how many lines above the method this line is
    if (gap >= 0 && gap <= DECORATORS_ABOVE_METHOD && gap < bestGap) {
      best = operation;
      bestGap = gap;
    }
  }
  return best;
}
