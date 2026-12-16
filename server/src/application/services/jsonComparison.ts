/**
 * Order-insensitive JSON value equality for replay comparisons.
 *
 * Replay semantics compare content and binding *values*, not serialization
 * artifacts: JSON objects are unordered (RFC 8259), and PostgreSQL jsonb
 * re-keys stored objects by (length, bytes) with order-insensitive equality.
 * Serialization-based comparisons that rely on key order make identical
 * replays conflict after a PG round-trip. This helper compares values:
 *   - objects: same key sets, equal values (order-insensitive)
 *   - arrays: same order, equal items (order-significant)
 *   - undefined is treated as an absent key; null is a distinct value
 *   - scalars compare with ===
 */
export function jsonEquivalent(left: unknown, right: unknown): boolean {
  if (left === undefined || right === undefined) {
    return left === undefined && right === undefined;
  }
  if (left === null || right === null || typeof left !== typeof right) {
    return left === right;
  }
  if (Array.isArray(left) || Array.isArray(right)) {
    if (!Array.isArray(left) || !Array.isArray(right) || left.length !== right.length) {
      return false;
    }
    return left.every((item, index) => jsonEquivalent(item, right[index]));
  }
  if (typeof left !== 'object') return left === right;
  const leftKeys = Object.keys(left as Record<string, unknown>)
    .filter((key) => (left as Record<string, unknown>)[key] !== undefined);
  const rightKeys = Object.keys(right as Record<string, unknown>)
    .filter((key) => (right as Record<string, unknown>)[key] !== undefined);
  if (leftKeys.length !== rightKeys.length) return false;
  return leftKeys.every((key) =>
    jsonEquivalent(
      (left as Record<string, unknown>)[key],
      (right as Record<string, unknown>)[key],
    ));
}
