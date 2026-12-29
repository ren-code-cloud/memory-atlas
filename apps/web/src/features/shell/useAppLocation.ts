import { useCallback, useEffect, useState } from 'react';
import type { AppSection } from './navigation';

const DEFAULT_SECTION: AppSection = 'overview';

export interface AppLocation {
  section: AppSection;
  /** Optional memory id for `#/memories/<id>`. */
  detail: string | null;
}

const SECTIONS: readonly AppSection[] = [
  'overview',
  'memories',
  'proposals',
  'search',
  'projects',
  'archive',
  'account',
  'sessions',
];

/** Reads the location from the URL hash. Unknown values fall back safely. */
export function parseHash(hash: string): AppLocation {
  const value = hash.replace(/^#\/?/, '');
  const [first, ...rest] = value.split('/');
  const section = (SECTIONS as readonly string[]).includes(first)
    ? (first as AppSection)
    : DEFAULT_SECTION;
  const rawDetail = rest.join('/');
  let detail: string | null = null;
  if (rawDetail.length > 0) {
    try {
      detail = decodeURIComponent(rawDetail);
    } catch {
      detail = null;
    }
  }
  return { section, detail: section === 'memories' ? detail : null };
}

/**
 * Hash-based application location. It survives refresh and back/forward
 * without adding a routing dependency.
 */
export function useAppLocation(): AppLocation & {
  navigate: (section: AppSection, detail?: string | null) => void;
} {
  const [location, setLocation] = useState<AppLocation>(() =>
    typeof window === 'undefined'
      ? { section: DEFAULT_SECTION, detail: null }
      : parseHash(window.location.hash),
  );

  useEffect(() => {
    const onHashChange = () => setLocation(parseHash(window.location.hash));
    window.addEventListener('hashchange', onHashChange);
    return () => window.removeEventListener('hashchange', onHashChange);
  }, []);

  const navigate = useCallback((section: AppSection, detail?: string | null) => {
    setLocation({ section, detail: detail ?? null });
    const target = detail ? `#/${section}/${encodeURIComponent(detail)}` : `#/${section}`;
    if (`#${window.location.hash.replace(/^#/, '')}` !== target) {
      window.location.hash = target.slice(1);
    }
  }, []);

  return { ...location, navigate };
}
