import type { AppSection } from './navigation';

export interface PageHelpDefinition {
  title: string;
  label: string;
  description: string;
}

export const PAGE_HELP: Record<AppSection, PageHelpDefinition> = {
  overview: {
    title: 'Overview',
    label: 'About Overview',
    description:
      'Check your workspace status, summary counts, and recent memories at a glance, or jump straight into common tasks.',
  },
  memories: {
    title: 'Memories',
    label: 'About Memories',
    description:
      'Explore your memories in the interactive map or list view, filter by project or scope, and review revisions or create new entries.',
  },
  proposals: {
    title: 'Proposals',
    label: 'About Proposals',
    description:
      'Review, edit, approve, or discard drafts suggested by AI assistants. Nothing is added to your saved memories until you approve it.',
  },
  search: {
    title: 'Search',
    label: 'About Search',
    description:
      'Find memories by keyword, meaning, or both, narrow results with filters, and rebuild the search index if it falls out of sync.',
  },
  projects: {
    title: 'Projects',
    label: 'About Projects',
    description:
      'Organize memories by project, link local folders to each project, and choose whether shared workspace memories are included.',
  },
  archive: {
    title: 'Archive',
    label: 'About Archive',
    description:
      'Review memories archived during this session or look up any memory revision by ID to inspect its history and restore it.',
  },
  account: {
    title: 'Account',
    label: 'About Account',
    description:
      'View read-only details for the account and session currently signed in on this browser.',
  },
  sessions: {
    title: 'Sessions',
    label: 'About Sessions',
    description:
      'See every browser signed in to your account and revoke any session you no longer use.',
  },
};
