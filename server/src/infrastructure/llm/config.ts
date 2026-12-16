export function requiredStringEnv(
  env: NodeJS.ProcessEnv,
  name: string,
  fallback: string,
): string {
  const value = (env[name] ?? fallback).trim();
  if (value.length === 0) throw new Error(`${name} must be a non-empty string`);
  return value;
}

export function optionalStringEnv(
  env: NodeJS.ProcessEnv,
  name: string,
): string | undefined {
  const value = env[name]?.trim();
  if (value === undefined || value.length === 0) return undefined;
  return value;
}

export function httpUrlEnv(
  env: NodeJS.ProcessEnv,
  name: string,
  fallback: string,
): string {
  const value = requiredStringEnv(env, name, fallback);
  let parsed: URL;
  try {
    parsed = new URL(value);
  } catch {
    throw new Error(`${name} must be a valid HTTP(S) URL`);
  }
  if ((parsed.protocol !== 'http:' && parsed.protocol !== 'https:') || parsed.hostname.length === 0) {
    throw new Error(`${name} must be a valid HTTP(S) URL`);
  }
  if (parsed.username.length > 0 || parsed.password.length > 0) {
    throw new Error(`${name} must not contain embedded credentials`);
  }
  return value.replace(/\/+$/, '');
}

export function fixedIntegerEnv(
  env: NodeJS.ProcessEnv,
  name: string,
  expected: number,
): number {
  const value = positiveIntegerEnv(env, name, expected, expected);
  if (value !== expected) throw new Error(`${name} must be ${expected}`);
  return value;
}

export function positiveIntegerEnv(
  env: NodeJS.ProcessEnv,
  name: string,
  fallback: number,
  max = 3_600_000,
): number {
  const raw = env[name];
  if (raw === undefined || raw === '') return fallback;
  const value = Number(raw);
  if (!Number.isInteger(value) || value < 1 || value > max) {
    throw new Error(`${name} must be an integer between 1 and ${max}`);
  }
  return value;
}

export function boundedNumberEnv(
  env: NodeJS.ProcessEnv,
  name: string,
  fallback: number,
  min: number,
  max: number,
): number {
  const raw = env[name];
  if (raw === undefined || raw === '') return fallback;
  const value = Number(raw);
  if (!Number.isFinite(value) || value < min || value > max) {
    throw new Error(`${name} must be a number between ${min} and ${max}`);
  }
  return value;
}
