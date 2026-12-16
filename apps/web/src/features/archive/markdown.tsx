import { type ReactNode } from 'react';
import styles from './markdown.module.css';

/** Renders generated Markdown as inert text without HTML injection. */

function renderInline(text: string, keyPrefix: string): ReactNode[] {
  const nodes: ReactNode[] = [];
  const pattern = /(`[^`]+`)|(\*\*[^*]+\*\*)|(\*[^*]+\*)/g;
  let lastIndex = 0;
  let match: RegExpExecArray | null;
  let key = 0;
  while ((match = pattern.exec(text)) !== null) {
    if (match.index > lastIndex) {
      nodes.push(<span key={`${keyPrefix}-t${key++}`}>{text.slice(lastIndex, match.index)}</span>);
    }
    if (match[1] !== undefined) {
      nodes.push(<code key={`${keyPrefix}-c${key++}`} className={styles.code}>{match[1].slice(1, -1)}</code>);
    } else if (match[2] !== undefined) {
      nodes.push(<strong key={`${keyPrefix}-b${key++}`}>{match[2].slice(2, -2)}</strong>);
    } else {
      nodes.push(<em key={`${keyPrefix}-i${key++}`}>{match[3].slice(1, -1)}</em>);
    }
    lastIndex = pattern.lastIndex;
  }
  if (lastIndex < text.length) {
    nodes.push(<span key={`${keyPrefix}-t${key++}`}>{text.slice(lastIndex)}</span>);
  }
  return nodes;
}

export function MarkdownView({ markdown }: { markdown: string }) {
  const lines = markdown.replace(/\r\n/g, '\n').split('\n');
  const blocks: ReactNode[] = [];
  let index = 0;
  let key = 0;

  while (index < lines.length) {
    const line = lines[index];

    if (line.startsWith('```')) {
      const code: string[] = [];
      index += 1;
      while (index < lines.length && !lines[index].startsWith('```')) {
        code.push(lines[index]);
        index += 1;
      }
      index += 1; // closing fence (or end of input)
      blocks.push(
        <pre key={`code-${key++}`} className={styles.codeBlock}><code>{code.join('\n')}</code></pre>,
      );
      continue;
    }

    const heading = /^(#{1,6})\s+(.*)$/.exec(line);
    if (heading) {
      const level = heading[1].length;
      const HeadingTag = `h${Math.min(level + 1, 6)}` as 'h2' | 'h3' | 'h4' | 'h5' | 'h6';
      blocks.push(<HeadingTag key={`h-${key++}`} className={styles[`h${level}`] ?? undefined}>{renderInline(heading[2], `h${key}`)}</HeadingTag>);
      index += 1;
      continue;
    }

    if (/^\s*(---+|\*\*\*+)\s*$/.test(line)) {
      blocks.push(<hr key={`hr-${key++}`} className={styles.rule} />);
      index += 1;
      continue;
    }

    if (line.startsWith('> ')) {
      const quote: string[] = [];
      while (index < lines.length && lines[index].startsWith('> ')) {
        quote.push(lines[index].slice(2));
        index += 1;
      }
      blocks.push(<blockquote key={`q-${key++}`} className={styles.quote}>{renderInline(quote.join(' '), `q${key}`)}</blockquote>);
      continue;
    }

    if (/^[-*] /.test(line)) {
      const items: string[] = [];
      while (index < lines.length && /^[-*] /.test(lines[index])) {
        items.push(lines[index].slice(2));
        index += 1;
      }
      blocks.push(
        <ul key={`ul-${key++}`} className={styles.list}>
          {items.map((item, index2) => <li key={`li-${key}-${index2}`}>{renderInline(item, `uli${key}-${index2}`)}</li>)}
        </ul>,
      );
      continue;
    }

    if (/^\d+[.)] /.test(line)) {
      const items: string[] = [];
      const start = index;
      while (index < lines.length && /^\d+[.)] /.test(lines[index])) {
        items.push(lines[index].replace(/^\d+[.)] /, ''));
        index += 1;
      }
      if (index === start) index += 1;
      blocks.push(
        <ol key={`ol-${key++}`} className={styles.list}>
          {items.map((item, index2) => <li key={`oli-${key}-${index2}`}>{renderInline(item, `oli${key}-${index2}`)}</li>)}
        </ol>,
      );
      continue;
    }

    if (line.trim().length === 0) {
      index += 1;
      continue;
    }

    const paragraph: string[] = [];
    while (index < lines.length && lines[index].trim().length > 0 &&
      !lines[index].startsWith('#') && !lines[index].startsWith('> ') &&
      !lines[index].startsWith('```') && !/^[-*] /.test(lines[index]) &&
      !/^\d+[.)] /.test(lines[index]) && !/^(---+|\*\*\*+)\s*$/.test(lines[index])) {
      paragraph.push(lines[index]);
      index += 1;
    }
    blocks.push(<p key={`p-${key++}`} className={styles.paragraph}>{renderInline(paragraph.join(' '), `p${key}`)}</p>);
  }

  return <div className={styles.markdown}>{blocks}</div>;
}
