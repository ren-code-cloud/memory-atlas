import { expect, it } from 'vitest';
import { PersonalApiError } from './api';
import { isSemanticUnavailableError } from './SearchView';

it('shows the semantic-unavailable notice only for 503 temporarily_unavailable', () => {
  expect(isSemanticUnavailableError(new PersonalApiError(503, 'temporarily_unavailable'))).toBe(
    true,
  );
});

it('never treats other error classes as semantic-unavailable', () => {
  for (const error of [
    new PersonalApiError(503, 'internal_error'),
    new PersonalApiError(500, 'temporarily_unavailable'),
    new PersonalApiError(401, 'authentication_failed'),
    new PersonalApiError(403, 'access_denied'),
    new PersonalApiError(400, 'invalid_request'),
    new PersonalApiError(500, 'internal_error'),
    new Error('503 temporarily_unavailable'),
    null,
    undefined,
    'temporarily_unavailable',
  ]) {
    expect(isSemanticUnavailableError(error)).toBe(false);
  }
});
