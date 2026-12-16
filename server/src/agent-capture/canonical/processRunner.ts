/**
 * Generic agent CLI process boundary.
 *
 * The child receives a minimal environment for agent discovery and its own
 * user-level authentication, without inheriting unrelated application secrets.
 */
import { agentChildEnvironment } from './childEnvironment';
import { spawn } from 'node:child_process';
import { createInterface } from 'node:readline';

export interface AgentProcessOutcome {
  exitCode: number | null;
  ok: boolean;
  errorDetail?: string;
}

export function runAgentProcess(
  command: string,
  args: string[],
  onLine: (line: string) => void,
): Promise<AgentProcessOutcome> {
  return new Promise((resolve) => {
    const stderrChunks: Buffer[] = [];
    let child;
    try {
      child = spawn(command, args, {
        stdio: ['ignore', 'pipe', 'pipe'],
        env: agentChildEnvironment(),
      });
    } catch (error) {
      resolve({
        exitCode: null,
        ok: false,
        errorDetail: `failed to start "${command}": ${error instanceof Error ? error.message : String(error)}`,
      });
      return;
    }

    const stdoutLines = createInterface({ input: child.stdout! });
    stdoutLines.on('line', onLine);
    child.stderr!.on('data', (chunk: Buffer) => {
      if (stderrChunks.length < 64) stderrChunks.push(chunk);
    });

    child.on('error', (error) => {
      const message = error.message.includes('ENOENT')
        ? `Agent command not found: "${command}". Point the agent's *_COMMAND environment variable at its executable.`
        : error.message;
      resolve({ exitCode: null, ok: false, errorDetail: message });
    });

    child.on('close', (code) => {
      stdoutLines.close();
      if (code === 0) {
        resolve({ exitCode: code, ok: true });
        return;
      }
      resolve({
        exitCode: code,
        ok: false,
        errorDetail: `"${command}" exited with code ${code}${stderrChunks.length > 0 ? '; see console output' : ''}`,
      });
      if (stderrChunks.length > 0) {
        process.stderr.write(stderrChunks.join('').toString());
      }
    });
  });
}
