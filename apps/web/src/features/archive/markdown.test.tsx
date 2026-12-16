import { describe, expect, it } from 'vitest';
import { render, screen } from '@testing-library/react';
import { MarkdownView } from './markdown';

function renderMarkdown(markdown: string) {
  return render(<MarkdownView markdown={markdown} />);
}

describe('MarkdownView safety and termination', () => {
  it('terminates on an unterminated fenced code block instead of hanging', () => {
    expect(() => renderMarkdown('```\nnever closed\nstill going')).not.toThrow();
    expect(screen.getByText(/never closed/)).toBeTruthy();
  });

  it('terminates on an unterminated ordered list item and renders it', () => {
    expect(() => renderMarkdown('1) first\n2) second\n\nplain')).not.toThrow();
    expect(screen.getByText('first')).toBeTruthy();
    expect(screen.getByText('plain')).toBeTruthy();
  });

  it('never executes embedded script or event-handler payloads', () => {
    const { container } = renderMarkdown(
      '<script>window.__pwned = true</script>\n\n<img src="x" onerror="window.__pwned = true">\n\nplain text',
    );
    expect(container.querySelector('script')).toBeNull();
    expect(container.querySelector('img')).toBeNull();
    expect((window as unknown as { __pwned?: boolean }).__pwned).toBeUndefined();
    expect(screen.getByText('plain text')).toBeTruthy();
  });

  it('renders inline code and emphasis without interpreting HTML entities as markup', () => {
    renderMarkdown('Use `docker compose` for **local** &lt;script&gt; runs.');
    expect(screen.getByText('docker compose')).toBeTruthy();
    expect(screen.getByText('local')).toBeTruthy();
    expect(document.body.querySelector('script')).toBeNull();
  });

  it('renders a plain document with headings and lists', () => {
    renderMarkdown('# Title\n\n## Section\n\n- alpha\n- beta\n\n> quoted');
    expect(screen.getByRole('heading', { name: 'Title' })).toBeTruthy();
    expect(screen.getByRole('heading', { name: 'Section' })).toBeTruthy();
    expect(screen.getByText('alpha')).toBeTruthy();
    expect(screen.getByText('quoted')).toBeTruthy();
  });
});
