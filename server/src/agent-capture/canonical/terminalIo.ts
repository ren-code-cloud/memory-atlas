/**
 * Terminal I/O shared by every memory-* entrypoint.
 *
 * SINGLE-OWNER stdin architecture: each process may create exactly one
 * interface via queueBasedIo(); a module-level guard rejects a second
 * concurrent owner. dispose() releases ownership for tests.
 *
 * Windows/TTY notes:
 *  - terminal mode is enabled only for a real TTY; forcing raw mode onto piped
 *    input corrupts line handling.
 *  - input typed while an agent turn runs is queued and drains after the turn.
 *  - EOF/Ctrl+C behave like /exit so finalization can always run.
 */
import { createInterface, type Interface } from 'node:readline';
import type { ConversationIo } from './captureDriver';

let activeOwner: symbol | null = null;

export type OwnedConversationIo = ConversationIo & {
  /** Releases stdin ownership (tests only; production exits the process). */
  dispose(): void;
};

export function queueBasedIo(
  input: NodeJS.ReadableStream = process.stdin,
): OwnedConversationIo {
  if (activeOwner !== null) {
    throw new Error(
      'queueBasedIo: another terminal input owner is already active in this process — ' +
        'exactly one component may own stdin.',
    );
  }
  const owner = Symbol('terminal-io-owner');
  activeOwner = owner;

  const pending: string[] = [];
  let notify: (() => void) | null = null;

  const terminal = Boolean((input as Partial<typeof process.stdin>).isTTY);
  const rl: Interface = createInterface({ input, terminal });
  rl.on('line', (line) => {
    pending.push(line);
    if (notify) {
      const wake = notify;
      notify = null;
      wake();
    }
  });
  rl.on('close', () => {
    pending.push('__eof__');
    if (notify) {
      const wake = notify;
      notify = null;
      wake();
    }
  });
  rl.on('SIGINT', () => {
    pending.push('/exit');
    if (notify) {
      const wake = notify;
      notify = null;
      wake();
    }
  });

  return {
    readLine: () =>
      new Promise<string | null>((resolve) => {
        const next = pending.shift();
        if (next !== undefined) {
          resolve(next === '__eof__' ? null : next);
          return;
        }
        notify = () => {
          const value = pending.shift();
          resolve(value === undefined || value === '__eof__' ? null : value);
        };
      }),
    write: (text: string) => process.stdout.write(text),
    writeLine: (text: string) => process.stdout.write(`${text}\n`),
    dispose: () => {
      rl.close();
      if (activeOwner === owner) activeOwner = null;
    },
  };
}

/** Parses a *_COMMAND env value into executable + prefix args; double quotes survive spaces. */
export function parseCommandEnv(raw: string): { command: string; prefix: string[] } {
  const parts = [...raw.trim().matchAll(/"([^"]*)"|(\S+)/g)].map((match) => match[1] ?? match[2] ?? '');
  return { command: parts[0] ?? '', prefix: parts.slice(1) };
}
