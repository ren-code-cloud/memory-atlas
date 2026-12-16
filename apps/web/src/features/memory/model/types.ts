export const MEMORY_TYPES = [
  'project',
  'conversation',
  'decision',
  'learning',
  'technical',
  'testing',
  'research',
] as const;

export type MemoryType = (typeof MEMORY_TYPES)[number];

export type MemorySource = 'chat' | 'editor' | 'terminal' | 'browser' | 'notes';

export interface Memory {
  id: string;
  title: string;
  type: MemoryType;
  /** ISO date, day precision. */
  date: string;
  summary: string;
  content?: string;
  tags: string[];
  source: MemorySource;
  /** Real project grouping signal from the backend (null = global scope). */
  projectId?: string | null;
  /** IDs of directly related memories. Symmetric across memories. */
  connections: string[];
}

export const MEMORY_TYPE_META: Record<MemoryType, { label: string }> = {
  project: { label: 'Project' },
  conversation: { label: 'Conversation' },
  decision: { label: 'Decision' },
  learning: { label: 'Learning' },
  technical: { label: 'Technical work' },
  testing: { label: 'Testing' },
  research: { label: 'Research' },
};

export const MEMORY_SOURCE_META: Record<MemorySource, { label: string }> = {
  chat: { label: 'Chat session' },
  editor: { label: 'Code editor' },
  terminal: { label: 'Terminal' },
  browser: { label: 'Web research' },
  notes: { label: 'Notes' },
};
