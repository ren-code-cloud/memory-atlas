import type { BackendGraphEnvelope } from './adapter';

/** Recorded backend transport envelope used by frontend contract tests. */
export const EMPLOYEE_ID = '01a032a1-7171-704e-8a99-692c943fea51';
export const KESTREL_ID = '01a0327a-569a-70a7-a944-16585803eaec';
export const ROOT_CAUSE_ID = '01a0327a-569a-7f50-8dee-b489f2fcfbb8';

export const ENVELOPE: BackendGraphEnvelope = {
  memories: [
    {
      id: EMPLOYEE_ID,
      title: 'Employee self endpoint returns 403 for valid sessions',
      type: 'problem',
      scope: 'project',
      projectId: '01a032a1-7142-7578-8c04-bf1c586f9406',
      featureIds: [],
      content: 'Authenticated users receive 403 from GET /api/employees/me.',
      summary: '403 on employee self endpoint despite valid authentication.',
      importance: 'high',
      confidence: 0.99,
      status: 'active',
      origin: 'human',
      sources: [
        {
          id: '01a032a1-7171-7163-80c4-7e06077b5a1b',
          kind: 'raw_record',
          role: 'primary',
          sessionId: '01a032a1-7165-73d1-8fc0-398b498e5db6',
          recordId: '01a032a1-7168-798f-862d-529c61507bb7',
        },
        {
          id: '01a032a1-7171-7639-bf03-e6a62851397f',
          kind: 'raw_record',
          role: 'supporting',
          sessionId: '01a032a1-7165-73d1-8fc0-398b498e5db6',
          recordId: '01a032a1-7168-7689-878b-86a5e1c54d1a',
        },
      ],
      tags: [],
      createdAt: '2026-08-20T13:10:00.000Z',
      updatedAt: '2026-08-20T13:10:00.000Z',
    },
    {
      id: KESTREL_ID,
      title: 'Adopt the Kestrel React frontend stack',
      type: 'decision',
      scope: 'project',
      projectId: '01a032a1-7142-7578-8c04-bf1c586f9406',
      featureIds: [],
      content: 'All Atlas Core UI work standardizes on the Kestrel React TypeScript frontend stack.',
      summary: 'Kestrel React is the Atlas Core UI standard.',
      importance: 'high',
      confidence: 0.93,
      status: 'active',
      origin: 'ai_extraction',
      sources: [
        {
          id: '01a0327a-569a-8000-8000-000000000001',
          kind: 'raw_record',
          role: 'primary',
          sessionId: '01a032a1-7165-73d1-8fc0-398b498e5db6',
          recordId: '01a032a1-7168-7689-878b-86a5e1c54d1a',
        },
      ],
      tags: ['frontend', 'kestrel'],
      createdAt: '2026-08-20T13:35:00.000Z',
      updatedAt: '2026-08-20T13:35:00.000Z',
    },
    {
      id: ROOT_CAUSE_ID,
      title: 'Full-file buffering caused the import crashes',
      type: 'root_cause',
      scope: 'global',
      projectId: null,
      featureIds: [],
      content: 'Memory exhaustion from buffering entire uploads was the root cause.',
      summary: 'Import crashes traced to full-file buffering.',
      importance: 'medium',
      confidence: 0.9,
      status: 'active',
      origin: 'human',
      sources: [
        {
          id: '01a0327a-569a-8000-8000-000000000002',
          kind: 'external',
          role: 'supporting',
          externalRef: 'https://example.local/postmortem',
        },
      ],
      tags: ['import', 'memory'],
      createdAt: '2026-08-19T10:00:00.000Z',
      updatedAt: '2026-08-19T10:00:00.000Z',
    },
  ],
  relationships: [
    {
      sourceMemoryId: KESTREL_ID,
      targetMemoryId: ROOT_CAUSE_ID,
    },
  ],
};
