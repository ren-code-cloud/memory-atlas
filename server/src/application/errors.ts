/**
 * Application-level error taxonomy. The API layer maps these to HTTP
 * responses; infrastructure adapters may also raise them for known
 * integrity conflicts.
 */
import type { EntityViolation, Violation } from '../../../src/domain';

export class UnauthorizedError extends Error {
  constructor(message = 'Authentication is required') {
    super(message);
    this.name = 'UnauthorizedError';
  }
}

export class ForbiddenError extends Error {
  constructor(message = 'The requested operation is not permitted') {
    super(message);
    this.name = 'ForbiddenError';
  }
}

export class NotFoundError extends Error {
  constructor(public readonly resource: string, public readonly id: string) {
    super(`${resource} "${id}" was not found`);
    this.name = 'NotFoundError';
  }
}

/** Domain validation failed (validateMemory / validateSession / etc.). */
export class DomainValidationError extends Error {
  constructor(
    message: string,
    public readonly violations: Array<Violation | EntityViolation>,
  ) {
    super(message);
    this.name = 'DomainValidationError';
  }
}

export class ValidationError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'ValidationError';
  }
}

export class MalformedIdentifierError extends ValidationError {
  constructor(message: string) {
    super(message);
    this.name = 'MalformedIdentifierError';
  }
}

/** Request conflicts with existing data (duplicate edge, illegal state, ...). */
export class ConflictError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'ConflictError';
  }
}

/** Classification of AI provider failures. */
export type LLMFailureKind =
  | 'timeout'
  | 'unavailable'
  | 'rate_limit'
  | 'malformed_response'
  | 'configuration';

/** Provider failures normalized by adapters; never leak SDK types upward. */
export class LLMProviderError extends Error {
  constructor(
    public readonly kind: LLMFailureKind,
    message: string,
    public readonly provider?: string,
  ) {
    super(message);
    this.name = 'LLMProviderError';
  }
}

/**
 * Classification of embedding provider failures. Dimension mismatches are
 * configuration errors; malformed vectors are structurally invalid payloads.
 */
export type EmbeddingFailureKind =
  | 'timeout'
  | 'unavailable'
  | 'rate_limit'
  | 'malformed'
  | 'dimension_mismatch';

export class EmbeddingProviderError extends Error {
  constructor(
    public readonly kind: EmbeddingFailureKind,
    message: string,
    public readonly provider?: string,
  ) {
    super(message);
    this.name = 'EmbeddingProviderError';
  }
}
