import type { MemoryGraph } from '../model/graph';

export type GraphHintKind = 'loading' | 'ready' | 'empty' | 'error';

export interface GraphHintInput {
  data: MemoryGraph | null;
  isLoading: boolean;
  isError: boolean;
  /** True while a retry refetch of a previously failed request is in flight. */
  isFetching: boolean;
  errorMessage?: string | null;
}

export interface GraphHint {
  kind: GraphHintKind;
  text: string;
}

/**
 * Single derivation for the atlas status line. Keeps the four states honest
 * and distinct so a failed graph request can never masquerade as endless
 * "Indexing memories…", and a genuinely empty atlas says so instead of
 * presenting "0 memories" as if it were a loaded visualization.
 */
export function describeGraphHint({
  data,
  isError,
  isFetching,
  errorMessage,
}: GraphHintInput): GraphHint {
  if (data) {
    if (data.nodes.length === 0) {
      return {
        kind: 'empty',
        text: 'The atlas is empty — memories appear here once sessions are captured and approved.',
      };
    }
    return {
      kind: 'ready',
      text: `${data.nodes.length} memories · ${data.edges.length} connections — drag to rotate, click a node to inspect`,
    };
  }
  if (isError && !isFetching) {
    const reason = errorMessage ? errorMessage.slice(0, 120) : 'unknown error';
    return { kind: 'error', text: `The 3D atlas could not be loaded (${reason}).` };
  }
  return { kind: 'loading', text: 'Indexing memories…' };
}
