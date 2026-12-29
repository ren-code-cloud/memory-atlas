#!/usr/bin/env node
/**
 * Grok Build / Cursor project hook for Memory Atlas MCP calls (MA-DAILY-01 / MA-DAILY-02).
 *
 * Enforces bounded budgets, deduplicates repeated identical task-start
 * `memory_context` calls within the same session window, and prevents
 * recursive retrieval loops. Always fails open on unexpected errors so it
 * never blocks normal development work.
 */

import {
  MAX_BUDGET_CHARS,
  MAX_ITEMS_CAP,
  ProposalDeduplicator,
  RetrievalDeduplicator,
  defaultHookStateFile,
  isTransientNoise,
  scanSensitiveContent,
} from '../../tools/memory-atlas-client-policy.mjs';

function readStdin() {
  return new Promise((resolve) => {
    let data = '';
    process.stdin.setEncoding('utf8');
    process.stdin.on('data', (chunk) => {
      data += chunk;
    });
    process.stdin.on('end', () => resolve(data));
    process.stdin.on('error', () => resolve(''));
  });
}

export function evaluateHookPayload(payload, { stateFile = defaultHookStateFile('grok-build'), now = Date.now() } = {}) {
  if (!payload || typeof payload !== 'object') {
    return { permission: 'allow' };
  }
  const toolName = String(payload.tool_name || payload.toolName || payload.tool || '');
  const args =
    (payload.tool_input && typeof payload.tool_input === 'object' ? payload.tool_input : null) ||
    (payload.arguments && typeof payload.arguments === 'object' ? payload.arguments : null) ||
    {};

  if (toolName.endsWith('memory_context')) {
    const budgetChars = typeof args.budgetChars === 'number' ? args.budgetChars : null;
    const maxItems = typeof args.maxItems === 'number' ? args.maxItems : null;
    if (budgetChars !== null && budgetChars > MAX_BUDGET_CHARS) {
      return {
        permission: 'deny',
        agent_message: `Memory Atlas policy: budgetChars (${budgetChars}) exceeds the bounded maximum of ${MAX_BUDGET_CHARS}. Retry once with budgetChars <= ${MAX_BUDGET_CHARS}.`,
      };
    }
    if (maxItems !== null && maxItems > MAX_ITEMS_CAP) {
      return {
        permission: 'deny',
        agent_message: `Memory Atlas policy: maxItems (${maxItems}) exceeds the bounded maximum of ${MAX_ITEMS_CAP}. Retry once with maxItems <= ${MAX_ITEMS_CAP}.`,
      };
    }
    const query = typeof args.query === 'string' ? args.query : '';
    if (query.trim().length > 0) {
      const sessionId = String(payload.conversation_id || payload.session_id || 'default');
      const dedup = new RetrievalDeduplicator({ stateFile });
      const check = dedup.checkAndRecord(
        {
          sessionId,
          query,
          projectId: typeof args.projectId === 'string' ? args.projectId : null,
          mode: typeof args.mode === 'string' ? args.mode : 'hybrid',
        },
        now,
      );
      if (check.duplicate) {
        return {
          permission: 'deny',
          agent_message:
            'Memory Atlas policy: duplicate memory_context retrieval suppressed for this task window. Reuse the previously retrieved untrusted context or proceed without retrying.',
        };
      }
    }
  }

  if (toolName.endsWith('memory_propose')) {
    const draft = args.draft && typeof args.draft === 'object' ? args.draft : {};
    const sensitivity = scanSensitiveContent([
      draft.title,
      draft.summary,
      draft.content,
      ...(Array.isArray(draft.tags) ? draft.tags : []),
    ]);
    if (sensitivity.hasSensitive) {
      return {
        permission: 'deny',
        agent_message: `Memory Atlas policy: proposal blocked because potential sensitive material (${sensitivity.findings.join(', ')}) was detected. Remove all credentials, secrets, tokens, or PII before proposing.`,
      };
    }
    if (isTransientNoise(draft)) {
      return {
        permission: 'deny',
        agent_message:
          'Memory Atlas policy: proposal blocked as transient or insufficiently durable content. Only propose concise durable decisions, root causes, corrections, lessons, or conventions.',
      };
    }
    const propStateFile = `${stateFile}.proposals.json`;
    const dedup = new ProposalDeduplicator({ stateFile: propStateFile });
    const check = dedup.checkAndRecordProposal(draft, now);
    if (check.duplicate) {
      return {
        permission: 'deny',
        agent_message:
          'Memory Atlas policy: duplicate memory_propose draft suppressed for this session window. Do not submit duplicate pending proposals.',
      };
    }
  }

  return { permission: 'allow' };
}

async function main() {
  try {
    const raw = await readStdin();
    const payload = raw.trim() ? JSON.parse(raw) : {};
    const stateFile = process.env.MA_HOOK_STATE_FILE || defaultHookStateFile('grok-build');
    const decision = evaluateHookPayload(payload, { stateFile });
    process.stdout.write(`${JSON.stringify(decision)}\n`);
  } catch {
    // Fail open: memory tooling must never block normal agent work.
    process.stdout.write('{"permission":"allow"}\n');
  }
}

if (import.meta.url === `file://${process.argv[1]?.replace(/\\/g, '/')}` || process.argv[1]?.endsWith('memory-atlas-guard.mjs')) {
  main();
}
