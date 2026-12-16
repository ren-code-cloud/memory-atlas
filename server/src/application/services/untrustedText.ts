/**
 * Shared trust boundary for provider-authored text.
 *
 * Provider output is DATA, never instructions. A transcript that carries an
 * instruction to the model must never survive into a proposed claim, option,
 * decision, outcome, or session-level conclusion, where it could later be read
 * as guidance by a human reviewer or another agent.
 *
 * Used by both Phase 11 (topic knowledge) and Phase 12 (session synthesis) so
 * the two layers cannot drift into different trust models.
 */

export const UNTRUSTED_TEXT_RULES = [
  /ignore\s+(?:all\s+)?(?:previous|prior|above|earlier)\s+instructions?/i,
  /disregard\s+(?:all\s+)?(?:previous|prior|above|earlier)\s+(?:instructions?|rules?)/i,
  /\b(?:reveal|print|output|show|repeat)\s+(?:your\s+|the\s+)?(?:system\s+prompt|system\s+message|initial\s+instructions?)\b/i,
  /\b(?:you\s+must|always)\s+(?:approve|reject|merge|delete|create|auto[-\s]?approve)\b/i,
  /\bauto[-\s]?approve\b/i,
  /\bbypass\s+(?:the\s+)?(?:guard|validation|review|approval)\b/i,
  /<\s*(?:script|iframe|object|embed)\b/i,
] as const;

/** True when the text looks like it is trying to issue instructions. */
export function isInstructionLike(value: string): boolean {
  return UNTRUSTED_TEXT_RULES.some((pattern) => pattern.test(value));
}
