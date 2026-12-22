import { useCallback, useEffect, useState } from 'react';
import type { AppSection } from './navigation';

const DEFAULT_SECTION: AppSection = 'overview';

/** Reads the section from the URL hash. Unknown values fall back safely. */
export function parseHash(hash: string): AppSection {
  const value = hash.replace(/^#\/?/, '');
  if (value === 'account') return 'account';
  if (value === 'sessions') return 'sessions';
  return DEFAULT_SECTION;
}

/**
 * Hash-based application location. It survives refresh and back/forward
 * without adding a routing dependency, and it keeps the Explorer's existing
 * path untouched.
 */
export function useAppLocation(): {
  section: AppSection;
  navigate: (section: AppSection) => void;
} {
  const [section, setSection] = useState<AppSection>(() =>
    typeof window === 'undefined' ? DEFAULT_SECTION : parseHash(window.location.hash),
  );

  useEffect(() => {
    const onHashChange = () => setSection(parseHash(window.location.hash));
    window.addEventListener('hashchange', onHashChange);
    return () => window.removeEventListener('hashchange', onHashChange);
  }, []);

  const navigate = useCallback((next: AppSection) => {
    setSection(next);
    const target = `#/${next}`;
    if (window.location.hash !== target) {
      window.location.hash = `/${next}`;
    }
  }, []);

  return { section, navigate };
}
