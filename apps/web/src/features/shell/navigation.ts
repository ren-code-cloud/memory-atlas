import type { ComponentType, SVGProps } from 'react';
import {
  AccountIcon,
  ArchiveIcon,
  InboxIcon,
  MemoriesIcon,
  OverviewIcon,
  ProjectsIcon,
  SearchIcon,
  SessionsIcon,
} from '@/components/icons/icons';

/** The functional destinations. The URL hash is their source of truth. */
export type AppSection =
  | 'overview'
  | 'memories'
  | 'proposals'
  | 'search'
  | 'projects'
  | 'archive'
  | 'account'
  | 'sessions';

export interface NavDestination {
  id: string;
  label: string;
  icon: ComponentType<SVGProps<SVGSVGElement> & { size?: number }>;
  /** Present when the destination renders. */
  section?: AppSection;
  /** Present when the destination is intentionally unavailable. */
  unavailableReason?: string;
}

/**
 * Primary navigation registry. Unavailable entries stay in the list so the
 * product shape is honest, but they carry a reason and no request path.
 */
export const PRIMARY_NAV: NavDestination[] = [
  { id: 'overview', label: 'Overview', icon: OverviewIcon, section: 'overview' },
  { id: 'memories', label: 'Memories', icon: MemoriesIcon, section: 'memories' },
  { id: 'proposals', label: 'Proposals', icon: InboxIcon, section: 'proposals' },
  { id: 'search', label: 'Search', icon: SearchIcon, section: 'search' },
  { id: 'projects', label: 'Projects', icon: ProjectsIcon, section: 'projects' },
  { id: 'archive', label: 'Archive', icon: ArchiveIcon, section: 'archive' },
];

/** Account navigation registry. Sign out is an action, not a destination. */
export const ACCOUNT_NAV: NavDestination[] = [
  { id: 'account', label: 'Account', icon: AccountIcon, section: 'account' },
  { id: 'sessions', label: 'Sessions', icon: SessionsIcon, section: 'sessions' },
];

export const SECTION_TITLES: Record<AppSection, string> = {
  overview: 'Overview',
  memories: 'Memories',
  proposals: 'Proposals',
  search: 'Search',
  projects: 'Projects',
  archive: 'Archive',
  account: 'Account',
  sessions: 'Sessions',
};

/** Shortens one identifier for display. The full value stays available. */
export function shortenIdentifier(value: string, head = 10, tail = 4): string {
  if (value.length <= head + tail + 1) return value;
  return `${value.slice(0, head)}…${value.slice(-tail)}`;
}
