import { isIP } from 'node:net';

export interface ApiRuntimeConfig {
  host: string;
  port: number;
  token?: string;
}

export function apiRuntimeConfigFromEnv(env: NodeJS.ProcessEnv = process.env): ApiRuntimeConfig {
  const host = env.API_HOST?.trim() || '127.0.0.1';
  validateHost(host);

  const rawPort = env.API_PORT?.trim() || '4310';
  if (!/^\d+$/.test(rawPort)) {
    throw new Error('API_PORT must be an integer between 1 and 65535');
  }
  const port = Number(rawPort);
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    throw new Error('API_PORT must be an integer between 1 and 65535');
  }

  const token = env.API_TOKEN?.trim() || undefined;
  if (!isLoopbackHost(host) && !token) {
    throw new Error('API_TOKEN is required when API_HOST is not loopback');
  }

  return { host, port, ...(token ? { token } : {}) };
}

export function isLoopbackHost(host: string): boolean {
  const normalized = host.toLowerCase();
  if (normalized === 'localhost' || normalized === '::1') return true;
  return isIP(normalized) === 4 && normalized.startsWith('127.');
}

function validateHost(host: string): void {
  if (host.length === 0 || host.length > 255 || /[\s/\\]/.test(host)) {
    throw new Error('API_HOST must be a valid hostname or IP address');
  }
  if (isIP(host) === 0 && !/^[A-Za-z0-9.-]+$/.test(host)) {
    throw new Error('API_HOST must be a valid hostname or IP address');
  }
}
