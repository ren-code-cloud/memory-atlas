import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { describePersonalError, PersonalApiError, personalApi } from './api';

function response(body: unknown, status = 200) {
  return Promise.resolve({
    ok: status >= 200 && status < 300,
    status,
    headers: new Headers(),
    json: () => Promise.resolve(body),
  } as Response);
}

let fetchMock: ReturnType<typeof vi.fn>;

beforeEach(() => {
  document.cookie = 'ma_csrf=csrf-proof';
  fetchMock = vi.fn(() => response({ status: 'ready' }));
  vi.stubGlobal('fetch', fetchMock);
});

afterEach(() => {
  vi.unstubAllGlobals();
});

it('reads the repository through the versioned same-origin path', async () => {
  const view = await personalApi.repository();
  expect(view.status).toBe('ready');
  const [url, init] = fetchMock.mock.calls[0] as [string, RequestInit];
  expect(url).toBe('/api/v1/repository');
  expect(init.credentials).toBe('same-origin');
});

it('sends the CSRF proof on state-changing requests only', async () => {
  await personalApi.provisionRepository();
  const [, init] = fetchMock.mock.calls[0] as [string, RequestInit];
  expect(new Headers(init.headers).get('x-csrf-token')).toBe('csrf-proof');

  fetchMock.mockClear();
  await personalApi.memories({ limit: 5, projectId: 'p1' });
  const [url, readInit] = fetchMock.mock.calls[0] as [string, RequestInit];
  expect(url).toBe('/api/v1/memories?limit=5&projectId=p1');
  expect(new Headers(readInit.headers).get('x-csrf-token')).toBeNull();
});

it('encodes path identifiers and the decide idempotency key', async () => {
  fetchMock.mockImplementation(() =>
    response({ token: 't', decision: 'approve', operation: 'op-1' }),
  );
  await personalApi.decide('token/with space', 'approve', 'key-1');
  const [url, init] = fetchMock.mock.calls[0] as [string, RequestInit];
  expect(url).toBe('/api/v1/proposals/token%2Fwith%20space/decide');
  expect(new Headers(init.headers).get('idempotency-key')).toBe('key-1');
  expect(init.body).toBe(JSON.stringify({ decision: 'approve' }));
});

it('maps failures to typed sanitized kinds and copy', async () => {
  fetchMock.mockImplementation(() => response({ error: 'conflict', message: 'x' }, 409));
  const failure = await personalApi.publish('token').catch((error: unknown) => error);
  expect(failure).toBeInstanceOf(PersonalApiError);
  expect((failure as PersonalApiError).kind).toBe('conflict');
  const copy = describePersonalError(failure);
  expect(copy).toContain('changed since you loaded it');
  expect(copy).not.toContain('token');
});

it('distinguishes a network failure from a server failure', async () => {
  fetchMock.mockImplementation(() => Promise.reject(new Error('offline')));
  const failure = await personalApi.repository().catch((error: unknown) => error);
  expect((failure as PersonalApiError).kind).toBe('network');
  expect(describePersonalError(failure)).toContain('Cannot reach');
});

it('bounds concurrent requests to the runtime worker count', async () => {
  let active = 0;
  let peak = 0;
  fetchMock.mockImplementation(async () => {
    active += 1;
    peak = Math.max(peak, active);
    await new Promise((resolve) => setTimeout(resolve, 10));
    active -= 1;
    return {
      ok: true,
      status: 200,
      headers: new Headers(),
      json: () => Promise.resolve({ status: 'ready' }),
    } as Response;
  });
  await Promise.all(Array.from({ length: 6 }, () => personalApi.repository()));
  expect(peak).toBeLessThanOrEqual(2);
});
