/**
 * Session-local archive log.
 *
 * The MVP-02B list contract returns active memories only, so a reloaded page
 * cannot discover archived ones. This log keeps the memories archived from
 * this browser session so they can be restored until the tab closes. It never
 * stores content, credentials or approval evidence.
 */

export interface ArchivedEntry {
  id: string;
  title: string;
  /** Revision of the archived head. */
  revision: number;
  archivedAt: string;
}

const KEY = 'memory-atlas-archive-log';
const LIMIT = 50;

function storage(): Storage | null {
  try {
    return window.sessionStorage;
  } catch {
    return null;
  }
}

export function readArchiveLog(): ArchivedEntry[] {
  const store = storage();
  if (!store) return [];
  try {
    const raw = store.getItem(KEY);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter(
      (entry): entry is ArchivedEntry =>
        typeof entry === 'object' &&
        entry !== null &&
        typeof (entry as ArchivedEntry).id === 'string' &&
        typeof (entry as ArchivedEntry).title === 'string' &&
        typeof (entry as ArchivedEntry).revision === 'number' &&
        typeof (entry as ArchivedEntry).archivedAt === 'string',
    );
  } catch {
    return [];
  }
}

function write(entries: ArchivedEntry[]): void {
  const store = storage();
  if (!store) return;
  try {
    store.setItem(KEY, JSON.stringify(entries.slice(0, LIMIT)));
  } catch {
    // A full or unavailable store never breaks the archive action.
  }
}

export function addArchiveEntry(entry: ArchivedEntry): void {
  const entries = readArchiveLog().filter((existing) => existing.id !== entry.id);
  write([entry, ...entries]);
}

export function removeArchiveEntry(id: string): void {
  write(readArchiveLog().filter((entry) => entry.id !== id));
}

export function clearArchiveLog(): void {
  const store = storage();
  if (!store) return;
  try {
    store.removeItem(KEY);
  } catch {
    // Ignore an unavailable store.
  }
}
