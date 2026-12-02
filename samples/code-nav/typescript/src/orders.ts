import { Line, lineTotal } from "./pricing";

/** The total of an order: the sum of its lines. */
export function orderTotal(lines: Line[]): number {
  return lines.reduce((sum, l) => sum + lineTotal(l), 0);
}
