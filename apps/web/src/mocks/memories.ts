import type { Memory } from '../features/memory/model/types';

type MockMemory = Omit<Memory, 'position'>;

export const MOCK_MEMORIES: MockMemory[] = [
  {
    id: 'creatoros-video-architecture',
    title: 'CreatorOS Video Architecture',
    type: 'project',
    date: '2026-08-18',
    summary:
      'Designed the architecture for the internal video workflow including scene composition, voice assets, timeline rendering, and export.',
    tags: ['CreatorOS', 'React', 'Video'],
    source: 'chat',
    connections: ['scene-generation', 'elevenlabs-audio', 'video-export-pipeline-decision'],
  },
  {
    id: 'scene-generation',
    title: 'Scene Generation Pipeline',
    type: 'technical',
    date: '2026-08-17',
    summary:
      'Built the deterministic scene generator that turns storyboard JSON into composed frames with layout, typography, and transitions.',
    tags: ['CreatorOS', 'Node.js', 'Rendering'],
    source: 'editor',
    connections: ['creatoros-video-architecture'],
  },
  {
    id: 'elevenlabs-audio',
    title: 'ElevenLabs Voice Integration',
    type: 'research',
    date: '2026-08-16',
    summary:
      'Evaluated voice models, latency budgets, and caching strategy for narration assets in the video pipeline.',
    tags: ['Audio', 'APIs', 'CreatorOS'],
    source: 'browser',
    connections: ['creatoros-video-architecture'],
  },
  {
    id: 'video-export-pipeline-decision',
    title: 'Video Export Decision',
    type: 'decision',
    date: '2026-08-19',
    summary:
      'Chose server-side frame rendering over client-side export to keep timing deterministic and free the UI thread.',
    tags: ['CreatorOS', 'Architecture'],
    source: 'chat',
    connections: ['creatoros-video-architecture', 'performance-api-testing'],
  },
  {
    id: 'mongodb-backup-restoration',
    title: 'MongoDB Backup Restoration',
    type: 'technical',
    date: '2026-08-17',
    summary:
      'Restored a production snapshot from backups, verified indexes and document counts, and documented the recovery runbook.',
    tags: ['MongoDB', 'DevOps'],
    source: 'terminal',
    connections: ['mongo-sharding-research', 'adb-troubleshooting'],
  },
  {
    id: 'mongo-sharding-research',
    title: 'MongoDB Sharding Research',
    type: 'research',
    date: '2026-08-11',
    summary:
      'Compared range vs hashed sharding strategies and estimated chunk rebalancing cost for the projected data growth.',
    tags: ['MongoDB', 'Databases'],
    source: 'browser',
    connections: ['mongodb-backup-restoration'],
  },
  {
    id: 'performance-api-testing',
    title: 'Performance API Testing',
    type: 'testing',
    date: '2026-08-12',
    summary:
      'Instrumented LCP and INP with the Performance API, wired metrics into CI, and caught a regression in route-level code splitting.',
    tags: ['Web Vitals', 'Testing', 'CI'],
    source: 'editor',
    connections: ['video-export-pipeline-decision', 'r3f-experiments'],
  },
  {
    id: 'cybersecurity-learning-roadmap',
    title: 'Cybersecurity Learning Roadmap',
    type: 'learning',
    date: '2026-08-16',
    summary:
      'Drafted a 12-week roadmap covering networking fundamentals, web exploitation labs, and OWASP Top 10 practice.',
    tags: ['Security', 'Learning'],
    source: 'notes',
    connections: ['weekly-review-conversation'],
  },
  {
    id: 'adb-troubleshooting',
    title: 'Android ADB Troubleshooting',
    type: 'technical',
    date: '2026-08-15',
    summary:
      'Diagnosed a flaky device connection, cleared stale USB debug authorizations, and scripted a clean reconnect flow.',
    tags: ['Android', 'ADB'],
    source: 'terminal',
    connections: ['mongodb-backup-restoration'],
  },
  {
    id: 'r3f-experiments',
    title: 'React Three Fiber Experiments',
    type: 'learning',
    date: '2026-08-14',
    summary:
      'Prototyped instanced particles and custom points materials; measured draw-call impact of per-frame buffer updates.',
    tags: ['Three.js', 'R3F', 'Graphics'],
    source: 'editor',
    connections: ['performance-api-testing'],
  },
  {
    id: 'agent-memory-design',
    title: 'Agent Memory Design Notes',
    type: 'project',
    date: '2026-08-13',
    summary:
      'Sketched the memory model for the agent: episodic records, semantic summaries, and relationship edges between entries.',
    tags: ['AI Agent', 'Architecture'],
    source: 'notes',
    connections: ['vector-search-strategy', 'weekly-review-conversation'],
  },
  {
    id: 'vector-search-strategy',
    title: 'Vector Search Strategy',
    type: 'decision',
    date: '2026-08-12',
    summary:
      'Decided on hybrid retrieval: embeddings for recall plus keyword scoring for precision, reranked before display.',
    tags: ['Search', 'Embeddings', 'AI Agent'],
    source: 'chat',
    connections: ['agent-memory-design'],
  },
  {
    id: 'weekly-review-conversation',
    title: 'Weekly Review Conversation',
    type: 'conversation',
    date: '2026-08-21',
    summary:
      'Long planning session reviewing the week: shipped video architecture work, agreed on security study cadence.',
    tags: ['Planning', 'Review'],
    source: 'chat',
    connections: [
      'cybersecurity-learning-roadmap',
      'agent-memory-design',
      'auth-flow-refactor',
      'figma-plugin-idea',
    ],
  },
  {
    id: 'auth-flow-refactor',
    title: 'Auth Flow Refactor',
    type: 'project',
    date: '2026-08-20',
    summary:
      'Moved session refresh into a background worker, removed three legacy redirects, and simplified the guarded-route helper.',
    tags: ['Auth', 'Refactoring'],
    source: 'editor',
    connections: ['weekly-review-conversation', 'keyboard-shortcuts-polish'],
  },
  {
    id: 'keyboard-shortcuts-polish',
    title: 'Keyboard Shortcuts Polish',
    type: 'testing',
    date: '2026-08-22',
    summary:
      'Audited shortcut conflicts across panels, added missing focus traps, and documented the full keymap.',
    tags: ['UX', 'Accessibility'],
    source: 'editor',
    connections: ['auth-flow-refactor'],
  },
  {
    id: 'figma-plugin-idea',
    title: 'Figma Plugin Idea Session',
    type: 'conversation',
    date: '2026-08-22',
    summary:
      'Brainstormed a plugin that extracts design tokens straight into TypeScript; parked after scoping effort.',
    tags: ['Design Tools', 'Ideas'],
    source: 'chat',
    connections: ['weekly-review-conversation'],
  },
];
