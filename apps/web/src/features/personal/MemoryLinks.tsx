import { useRef, useState } from 'react';
import type { MemoryGraph } from '@/features/memory/model/graph';
import ui from './Library.module.css';

function reason(signals?: string[]) {
  for (const [key, label] of [
    ['shared_tags', 'Shared tags'],
    ['shared_features', 'Shared features'],
    ['shared_terms', 'Shared terms'],
  ]) {
    const match = signals?.find((signal) => signal.startsWith(key + ':'));
    if (match)
      return (
        label +
        ' · ' +
        match
          .slice(key.length + 1)
          .split(',')
          .join(', ')
      );
  }
  if (signals?.some((signal) => signal.startsWith('embedding:'))) return 'Similar content';
  return null;
}

interface Props {
  graph: MemoryGraph;
  current: string;
  title: string;
  onOpen: (id: string) => void;
}

export function MemoryLinks({ graph, current, title, onOpen }: Props) {
  const [preview, setPreview] = useState<string | null>(null);
  const trigger = useRef<HTMLButtonElement | null>(null);
  const links = graph.edges.flatMap((edge) => {
    const outgoing = edge.source.memory.id === current;
    if (!outgoing && edge.target.memory.id !== current) return [];
    const target = (outgoing ? edge.target : edge.source).memory;
    return [{ edge, target, inferred: edge.origin === 'inferred', outgoing }];
  });
  const close = () => {
    setPreview(null);
    trigger.current?.focus();
  };

  return (
    <div aria-label="Discovered relationships" role="group">
      {[false, true].map((inferred) => {
        const items = links.filter((link) => link.inferred === inferred);
        if (!items.length) return null;
        const selected = items.find((link) => link.edge.id === preview);
        return (
          <section className={ui.links} key={String(inferred)} data-inferred={inferred}>
            <h3>
              {inferred ? 'Inferred' : 'Confirmed'} links ({items.length})
            </h3>
            <div className={ui.tree}>
              <strong>{title}</strong>
              <div>
                {items.map(({ edge, target, outgoing }) => (
                  <button
                    key={edge.id}
                    aria-expanded={preview === edge.id}
                    onClick={(event) => {
                      if (preview === edge.id) return close();
                      trigger.current = event.currentTarget;
                      setPreview(edge.id);
                    }}
                  >
                    <span>
                      {target.title}
                      <small>
                        {inferred
                          ? (reason(edge.signals) ?? 'Inferred')
                          : (outgoing ? 'Outgoing' : 'Incoming') +
                            ' · ' +
                            (edge.kind ?? 'Related').replace(/_/g, ' ')}
                      </small>
                    </span>
                    <span aria-hidden="true">→</span>
                  </button>
                ))}
              </div>
            </div>
            {selected && (
              <div
                key={selected.edge.id}
                className={ui.preview}
                onKeyDown={(event) => {
                  if (event.key === 'Escape') close();
                }}
              >
                <button autoFocus onClick={close}>
                  ← Close preview
                </button>
                <div>
                  <section>
                    <strong>{selected.target.title}</strong>
                    <p>{selected.target.summary}</p>
                  </section>
                  <section>
                    <strong>{inferred ? 'Why this appeared' : 'Relationship'}</strong>
                    <p>
                      {selected.edge.explanation ||
                        reason(selected.edge.signals) ||
                        (inferred ? 'No explanation provided.' : selected.edge.kind)}
                    </p>
                    {inferred && <small>Suggested connection · Unverified</small>}
                  </section>
                </div>
                <button className={ui.open} onClick={() => onOpen(selected.target.id)}>
                  Open memory →
                </button>
              </div>
            )}
          </section>
        );
      })}
    </div>
  );
}
