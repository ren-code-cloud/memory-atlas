import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import { StrictMode } from 'react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import { ACCOUNT_NAV, PRIMARY_NAV, type AppSection } from '@/features/shell/navigation';
import { PAGE_HELP } from '@/features/shell/pageHelp';
import { computePopoverPosition, PageInfo } from './PageInfo';

afterEach(() => {
  cleanup();
  vi.useRealTimers();
});

function renderPageInfo(props?: Partial<React.ComponentProps<typeof PageInfo>>) {
  return render(
    <div>
      <PageInfo
        title="Overview"
        label="About Overview"
        description="Check your workspace status and recent memories at a glance."
        routeKey="overview:main"
        {...props}
      />
      <button type="button">Outside control</button>
    </div>,
  );
}

function dispatchPointer(
  target: Element,
  type: 'pointerover' | 'pointerout' | 'pointerdown',
  pointerType: 'mouse' | 'touch' | 'pen',
) {
  const event = new MouseEvent(type, { bubbles: true, cancelable: true });
  Object.defineProperty(event, 'pointerType', { value: pointerType });
  fireEvent(target, event);
}

describe('PageInfo', () => {
  it('exposes accessible dialog semantics and omits any native title attribute', () => {
    renderPageInfo();

    const trigger = screen.getByRole('button', { name: 'About Overview' });
    expect(trigger.getAttribute('title')).toBeNull();
    expect(trigger.getAttribute('aria-haspopup')).toBe('dialog');
    expect(trigger.getAttribute('aria-expanded')).toBe('false');
    expect(trigger.getAttribute('aria-controls')).toBeNull();
    expect(trigger.getAttribute('aria-describedby')).toBeNull();

    fireEvent.click(trigger);

    const dialog = screen.getByRole('dialog', { name: 'Overview' });
    expect(dialog.getAttribute('aria-modal')).toBe('false');
    expect(dialog.getAttribute('data-page-info')).toBe('true');
    expect(dialog.getAttribute('data-pinned')).toBe('true');
    expect(trigger.getAttribute('aria-expanded')).toBe('true');
    expect(trigger.getAttribute('aria-controls')).toBe(dialog.id);
    expect(trigger.getAttribute('aria-describedby')).toBe(
      dialog.getAttribute('aria-describedby'),
    );
    expect(dialog.textContent).toContain(
      'Check your workspace status and recent memories at a glance.',
    );
  });

  it('opens after hoverDelayMs (250ms) and cancels if pointer leaves early', () => {
    vi.useFakeTimers();
    renderPageInfo();
    const trigger = screen.getByRole('button', { name: 'About Overview' });

    dispatchPointer(trigger, 'pointerover', 'mouse');
    act(() => {
      vi.advanceTimersByTime(200);
    });
    expect(screen.queryByRole('dialog')).toBeNull();

    // Leaving before 250ms cancels the pending hover open.
    dispatchPointer(trigger, 'pointerout', 'mouse');
    act(() => {
      vi.advanceTimersByTime(100);
    });
    expect(screen.queryByRole('dialog')).toBeNull();

    // Hovering for the full 250ms opens the popover.
    dispatchPointer(trigger, 'pointerover', 'mouse');
    act(() => {
      vi.advanceTimersByTime(249);
    });
    expect(screen.queryByRole('dialog')).toBeNull();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(screen.getByRole('dialog', { name: 'Overview' })).toBeTruthy();
  });

  it('keeps hover popover open while pointer travels into popover and dismisses after closeDelayMs', () => {
    vi.useFakeTimers();
    renderPageInfo();
    const trigger = screen.getByRole('button', { name: 'About Overview' });

    dispatchPointer(trigger, 'pointerover', 'mouse');
    act(() => {
      vi.advanceTimersByTime(250);
    });
    const dialog = screen.getByRole('dialog', { name: 'Overview' });

    // Move off trigger toward popover, then enter popover before 160ms elapses.
    dispatchPointer(trigger, 'pointerout', 'mouse');
    act(() => {
      vi.advanceTimersByTime(100);
    });
    dispatchPointer(dialog, 'pointerover', 'mouse');
    act(() => {
      vi.advanceTimersByTime(500);
    });
    expect(screen.getByRole('dialog', { name: 'Overview' })).toBeTruthy();

    // Leaving the popover dismisses after 160ms.
    dispatchPointer(dialog, 'pointerout', 'mouse');
    act(() => {
      vi.advanceTimersByTime(159);
    });
    expect(screen.getByRole('dialog', { name: 'Overview' })).toBeTruthy();

    act(() => {
      vi.advanceTimersByTime(1);
    });
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('pins on click, promotes hover-open to pinned on click, and closes on second click', () => {
    vi.useFakeTimers();
    renderPageInfo();
    const trigger = screen.getByRole('button', { name: 'About Overview' });

    // Open via hover, then click to promote to pinned rather than closing.
    dispatchPointer(trigger, 'pointerover', 'mouse');
    act(() => {
      vi.advanceTimersByTime(250);
    });
    expect(screen.getByRole('dialog').getAttribute('data-pinned')).toBeNull();

    fireEvent.click(trigger);
    expect(screen.getByRole('dialog').getAttribute('data-pinned')).toBe('true');

    // Leaving trigger does not dismiss a pinned popover.
    dispatchPointer(trigger, 'pointerout', 'mouse');
    act(() => {
      vi.advanceTimersByTime(500);
    });
    expect(screen.getByRole('dialog', { name: 'Overview' })).toBeTruthy();

    // Second click unpins and closes.
    fireEvent.click(trigger);
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('opens immediately on keyboard focus, stays open if focus enters popover, and closes on outside blur without trapping focus', () => {
    renderPageInfo();
    const trigger = screen.getByRole('button', { name: 'About Overview' });
    const outside = screen.getByRole('button', { name: 'Outside control' });

    fireEvent.focus(trigger);
    const dialog = screen.getByRole('dialog', { name: 'Overview' });
    expect(dialog).toBeTruthy();

    // Clicking or selecting text inside the popover must be able to move focus there.
    dialog.focus();
    fireEvent.blur(trigger, { relatedTarget: dialog });
    expect(document.activeElement).toBe(dialog);
    expect(screen.getByRole('dialog', { name: 'Overview' })).toBeTruthy();

    // Moving focus outside closes the focus-opened popover without trapping focus.
    outside.focus();
    fireEvent.blur(dialog, { relatedTarget: outside });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(outside);
  });

  it('toggles pinned state cleanly on Enter and Space keys', () => {
    renderPageInfo();
    const trigger = screen.getByRole('button', { name: 'About Overview' });

    fireEvent.keyDown(trigger, { key: 'Enter' });
    expect(screen.getByRole('dialog').getAttribute('data-pinned')).toBe('true');

    fireEvent.keyDown(trigger, { key: 'Enter' });
    expect(screen.queryByRole('dialog')).toBeNull();

    fireEvent.keyDown(trigger, { key: ' ' });
    expect(screen.getByRole('dialog').getAttribute('data-pinned')).toBe('true');

    fireEvent.keyDown(trigger, { key: ' ' });
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('closes on Escape from hover, focus, and pinned states without stealing unrelated focus on hover', () => {
    vi.useFakeTimers();
    renderPageInfo();
    const trigger = screen.getByRole('button', { name: 'About Overview' });
    const outside = screen.getByRole('button', { name: 'Outside control' });

    // Hover state
    outside.focus();
    dispatchPointer(trigger, 'pointerover', 'mouse');
    act(() => {
      vi.advanceTimersByTime(250);
    });
    expect(screen.getByRole('dialog')).toBeTruthy();
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(outside);

    // Focus state
    fireEvent.focus(trigger);
    expect(screen.getByRole('dialog')).toBeTruthy();
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(trigger);

    // Pinned state
    outside.focus();
    fireEvent.click(trigger);
    expect(screen.getByRole('dialog').getAttribute('data-pinned')).toBe('true');
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(trigger);
  });

  it('dismisses an open or pinned popover on outside pointerdown without stealing focus', () => {
    renderPageInfo();
    const trigger = screen.getByRole('button', { name: 'About Overview' });
    const outside = screen.getByRole('button', { name: 'Outside control' });

    fireEvent.click(trigger);
    expect(screen.getByRole('dialog')).toBeTruthy();

    outside.focus();
    dispatchPointer(outside, 'pointerdown', 'mouse');
    expect(screen.queryByRole('dialog')).toBeNull();
    expect(document.activeElement).toBe(outside);
  });

  it('ignores touch pointerEnter hover and toggles open/closed on tap', () => {
    vi.useFakeTimers();
    renderPageInfo();
    const trigger = screen.getByRole('button', { name: 'About Overview' });

    dispatchPointer(trigger, 'pointerover', 'touch');
    act(() => {
      vi.advanceTimersByTime(500);
    });
    expect(screen.queryByRole('dialog')).toBeNull();

    // Touch tap fires pointerdown -> focus -> click.
    dispatchPointer(trigger, 'pointerdown', 'touch');
    fireEvent.focus(trigger);
    expect(screen.queryByRole('dialog')).toBeNull();

    fireEvent.click(trigger);
    expect(screen.getByRole('dialog', { name: 'Overview' })).toBeTruthy();

    fireEvent.click(trigger);
    expect(screen.queryByRole('dialog')).toBeNull();
  });

  it('immediately closes open or pinned popover on routeKey change and avoids stale content', () => {
    const { rerender } = render(
      <StrictMode>
        <PageInfo
          title="Overview"
          label="About Overview"
          description="Overview description."
          routeKey="overview:main"
        />
      </StrictMode>,
    );

    const trigger = screen.getByRole('button', { name: 'About Overview' });
    fireEvent.click(trigger);
    expect(screen.getByRole('dialog', { name: 'Overview' }).textContent).toContain(
      'Overview description.',
    );

    rerender(
      <StrictMode>
        <PageInfo
          title="Search"
          label="About Search"
          description="Search description."
          routeKey="search:main"
        />
      </StrictMode>,
    );

    expect(screen.queryByRole('dialog')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'About Search' }));
    const dialog = screen.getByRole('dialog', { name: 'Search' });
    expect(dialog.textContent).toContain('Search description.');
    expect(dialog.textContent).not.toContain('Overview description.');
  });

  it('does not open on hover while a modal dialog is mounted and yields Escape to that dialog', () => {
    vi.useFakeTimers();
    render(
      <div>
        <PageInfo
          title="Overview"
          label="About Overview"
          description="Check your workspace status and recent memories at a glance."
          routeKey="overview:main"
        />
        <div role="dialog" aria-modal="true" aria-label="Blocking dialog">
          <button type="button">Dialog action</button>
        </div>
      </div>,
    );

    const trigger = screen.getByRole('button', { name: 'About Overview' });
    dispatchPointer(trigger, 'pointerover', 'mouse');
    act(() => {
      vi.advanceTimersByTime(300);
    });
    expect(screen.queryByRole('dialog', { name: 'Overview' })).toBeNull();

    fireEvent.click(trigger);
    expect(screen.getByRole('dialog', { name: 'Overview' })).toBeTruthy();
    const dialogAction = screen.getByRole('button', { name: 'Dialog action' });
    dialogAction.focus();
    fireEvent.focusIn(dialogAction);
    expect(screen.queryByRole('dialog', { name: 'Overview' })).toBeNull();

    fireEvent.click(trigger);
    expect(screen.getByRole('dialog', { name: 'Overview' })).toBeTruthy();
    dialogAction.focus();
    fireEvent.keyDown(document, { key: 'Escape' });
    expect(screen.queryByRole('dialog', { name: 'Overview' })).toBeNull();
    expect(document.activeElement).toBe(dialogAction);
  });

  it('does not toggle pinned state on key repeat', () => {
    renderPageInfo();
    const trigger = screen.getByRole('button', { name: 'About Overview' });
    fireEvent.keyDown(trigger, { key: 'Enter' });
    expect(screen.getByRole('dialog').getAttribute('data-pinned')).toBe('true');
    fireEvent.keyDown(trigger, { key: 'Enter', repeat: true });
    expect(screen.getByRole('dialog').getAttribute('data-pinned')).toBe('true');
  });
});

describe('computePopoverPosition', () => {
  it('places popover below and aligned to trigger left by default', () => {
    const pos = computePopoverPosition(
      { top: 12, bottom: 44, left: 80, right: 112, width: 32, height: 32 },
      { width: 280, height: 100 },
      { width: 1280, height: 800 },
    );
    expect(pos).toEqual({ top: 52, left: 80, placement: 'bottom' });
  });

  it('clamps to the right viewport edge with margin', () => {
    const pos = computePopoverPosition(
      { top: 12, bottom: 44, left: 1120, right: 1152, width: 32, height: 32 },
      { width: 300, height: 100 },
      { width: 1280, height: 800 },
    );
    expect(pos).toEqual({ top: 52, left: 968, placement: 'bottom' });
  });

  it('clamps within a narrow 390px mobile viewport', () => {
    const pos = computePopoverPosition(
      { top: 12, bottom: 40, left: 160, right: 188, width: 28, height: 28 },
      { width: 360, height: 110 },
      { width: 390, height: 844 },
    );
    expect(pos).toEqual({ top: 48, left: 18, placement: 'bottom' });
  });

  it('flips to top placement when bottom placement overflows and space exists above', () => {
    const pos = computePopoverPosition(
      { top: 720, bottom: 752, left: 80, right: 112, width: 32, height: 32 },
      { width: 280, height: 120 },
      { width: 1280, height: 800 },
    );
    expect(pos).toEqual({ top: 592, left: 80, placement: 'top' });
  });

  it('falls back to clamped bottom placement when neither above nor below has room', () => {
    const pos = computePopoverPosition(
      { top: 40, bottom: 72, left: 40, right: 72, width: 32, height: 32 },
      { width: 240, height: 200 },
      { width: 640, height: 220 },
    );
    expect(pos).toEqual({ top: 12, left: 40, placement: 'bottom' });
  });
});

describe('PAGE_HELP registry', () => {
  const allSections: AppSection[] = [...PRIMARY_NAV, ...ACCOUNT_NAV]
    .map((item) => item.section)
    .filter((section): section is AppSection => section !== undefined);

  it('covers all eight AppSection destinations with concise, plain-language copy', () => {
    expect(Object.keys(PAGE_HELP).sort()).toEqual([...allSections].sort());
    expect(allSections).toHaveLength(8);

    const forbidden = /\b(FTS5|list contract|backend rules|PostgreSQL|SQLite)\b/i;

    for (const section of allSections) {
      const entry = PAGE_HELP[section];
      expect(entry.title.trim().length).toBeGreaterThan(0);
      expect(entry.label).toBe(`About ${entry.title}`);
      expect(entry.description.trim().length).toBeGreaterThan(20);
      expect(entry.description).not.toMatch(forbidden);
      const sentences = entry.description
        .split(/[.!?]+/)
        .map((part) => part.trim())
        .filter(Boolean);
      expect(sentences.length).toBeGreaterThanOrEqual(1);
      expect(sentences.length).toBeLessThanOrEqual(2);
    }
  });
});
