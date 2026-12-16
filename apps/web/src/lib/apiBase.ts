/** Uses the same-origin API by default; VITE_API_BASE supports split deployments. */
export const API_BASE =
  (import.meta.env.VITE_API_BASE as string | undefined) ?? '';

export async function apiFetch<T>(path: string, init?: RequestInit): Promise<T> {
  const response = await fetch(`${API_BASE}${path}`, {
    headers: { 'content-type': 'application/json' },
    ...init,
  });
  if (!response.ok) {
    const body = await response.text().catch(() => '');
    throw new Error(`API ${response.status} ${path}${body ? `: ${body.slice(0, 200)}` : ''}`);
  }
  return response.json() as Promise<T>;
}
