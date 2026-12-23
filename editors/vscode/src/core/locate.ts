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

// A declared route such as `one = query(Order).get()` has no method, so the CLI gives no line for
// it. This finds `member =` (or `member: ... =`) in the body of `class unit` in the file's text.
// Returns the 1-based line, or undefined. Decorators and blank lines inside the class are fine.
// `from` is the 1-based line the CLI gives for the unit (its first decorator); the search for the
// class starts there, so a unit whose name is not its class name is found too.
export function declaredLine(text: string, unit: string, member: string, from?: number): number | undefined {
  const lines = text.split(/\r?\n/);
  const classLine = from !== undefined ? /^(\s*)class\s/ : new RegExp(`^(\\s*)class\\s+${escape(unit)}\\b`);
  const assign = new RegExp(`^\\s+${escape(member)}\\s*(:[^=]*)?=(?!=)`);
  for (let index = from !== undefined ? Math.max(0, from - 1) : 0; index < lines.length; index++) {
    const found = classLine.exec(lines[index]);
    if (!found) {
      continue;
    }
    const indent = found[1].length;
    for (let inner = index + 1; inner < lines.length; inner++) {
      const line = lines[inner];
      if (line.trim() === "" || line.trimStart().startsWith("#")) {
        continue;
      }
      const lineIndent = line.length - line.trimStart().length;
      if (lineIndent <= indent) {
        break; // the class has ended
      }
      if (assign.test(line)) {
        return inner + 1;
      }
    }
    if (from !== undefined) {
      return undefined; // only the unit's own class
    }
  }
  return undefined;
}

function escape(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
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
