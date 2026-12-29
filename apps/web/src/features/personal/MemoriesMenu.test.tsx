import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CameraAction } from '@/components/organisms/BrainVisualization/cameraBus';
import {
  DEFAULT_MEMORIES_DISPLAY_PREFS,
  loadMemoriesDisplayPrefs,
  MemoriesMenu,
  memoriesDisplayStorageKey,
  parseMemoriesDisplayPrefs,
  saveMemoriesDisplayPrefs,
  type MemoriesDisplayPrefs,
} from './MemoriesMenu';

/** jsdom has no matchMedia; the compact hook needs a desktop stub. */
beforeAll(() => {
  Object.defineProperty(window, 'matchMedia', {
    writable: true,
    configurable: true,
    value: vi.fn((query: string) => ({
      matches: false,
      media: query,
      onchange: null,
      addEventListener: vi.fn(),
      removeEventListener: vi.fn(),
      addListener: vi.fn(),
      removeListener: vi.fn(),
      dispatchEvent: vi.fn(),
    })),
  });
});

/** Node's experimental localStorage can shadow jsdom's; install a real store. */
function installStorage() {
  const store = new Map<string, string>();
  Object.defineProperty(window, 'localStorage', {
    configurable: true,
    writable: true,
    value: {
      getItem: (key: string) => store.get(key) ?? null,
      setItem: (key: string, value: string) => {
        store.set(key, value);
      },
      removeItem: (key: string) => {
        store.delete(key);
      },
      clear: () => store.clear(),
      key: (index: number) => Array.from(store.keys())[index] ?? null,
      get length() {
        return store.size;
      },
    },
  });
}

beforeEach(() => {
  installStorage();
});

afterEach(() => {
  cleanup();
});

interface SetupArgs {
  prefs?: MemoriesDisplayPrefs;
  activeFilterCount?: number;
  onCameraAction?: (action: CameraAction) => void;
}

function setup(args: SetupArgs = {}) {
  const onPrefsChange = vi.fn();
  const onProjectChange = vi.fn();
  const onScopeChange = vi.fn();
  const onCameraAction = args.onCameraAction ?? vi.fn();
  render(
    <MemoriesMenu
      prefs={args.prefs ?? { ...DEFAULT_MEMORIES_DISPLAY_PREFS }}
      activeFilterCount={args.activeFilterCount ?? 0}
      projectId=""
      scope=""
      onPrefsChange={onPrefsChange}
      onProjectChange={onProjectChange}
      onScopeChange={onScopeChange}
      onCameraAction={onCameraAction}
    />,
  );
  return { onPrefsChange, onProjectChange, onScopeChange, onCameraAction };
}

function openMenu() {
  const trigger = screen.getByRole('button', { name: /^Memories options/ });
  fireEvent.click(trigger);
  return { trigger, menu: screen.getByRole('menu', { name: 'Memories options' }) };
}

describe('MemoriesMenu', () => {
  it('opens from the trigger, exposes menu semantics and focuses the checked view', () => {
    setup();
    const { trigger, menu } = openMenu();
    expect(trigger.getAttribute('aria-haspopup')).toBe('menu');
    expect(trigger.getAttribute('aria-expanded')).toBe('true');
    expect(trigger.getAttribute('aria-controls')).toBe(menu.id);
    const neuralMap = screen.getByRole('menuitemradio', { name: /Neural map/ });
    expect(neuralMap.getAttribute('aria-checked')).toBe('true');
    expect(screen.getByRole('menuitemradio', { name: /List view/ }).getAttribute('aria-checked')).toBe(
      'false',
    );
    expect(document.activeElement).toBe(neuralMap);
  });

  it('announces the active filter count on the trigger', () => {
    setup({ activeFilterCount: 2 });
    expect(screen.getByRole('button', { name: 'Memories options, 2 filters active' })).toBeTruthy();
  });

  it('closes on Escape and returns focus to the trigger', () => {
    setup();
    const { trigger, menu } = openMenu();
    fireEvent.keyDown(menu, { key: 'Escape' });
    expect(screen.queryByRole('menu')).toBeNull();
    expect(trigger.getAttribute('aria-expanded')).toBe('false');
    expect(document.activeElement).toBe(trigger);
  });

  it('closes on an outside pointerdown without stealing focus', () => {
    setup();
    openMenu();
    fireEvent.pointerDown(document.body);
    expect(screen.queryByRole('menu')).toBeNull();
  });

  it('reports a view selection and closes the menu', () => {
    const { onPrefsChange } = setup();
    openMenu();
    fireEvent.click(screen.getByRole('menuitemradio', { name: /List view/ }));
    expect(onPrefsChange).toHaveBeenCalledWith({ view: 'list' });
    expect(screen.queryByRole('menu')).toBeNull();
  });

  it('reports display toggle changes and stays open', () => {
    const { onPrefsChange } = setup();
    openMenu();
    fireEvent.click(screen.getByRole('menuitemcheckbox', { name: /Show legend/ }));
    expect(onPrefsChange).toHaveBeenCalledWith({ legendVisible: false });
    fireEvent.click(screen.getByRole('menuitemcheckbox', { name: /Show connections/ }));
    expect(onPrefsChange).toHaveBeenCalledWith({ connectionsVisible: false });
    fireEvent.click(screen.getByRole('menuitemcheckbox', { name: /Show recent memories/ }));
    expect(onPrefsChange).toHaveBeenCalledWith({ recentVisible: false });
    expect(screen.getByRole('menu')).toBeTruthy();
  });

  it('dispatches camera actions through the injected bus handler', () => {
    const { onCameraAction } = setup();
    openMenu();
    fireEvent.click(screen.getByRole('menuitem', { name: 'Reset view' }));
    expect(onCameraAction).toHaveBeenCalledWith('reset');
    fireEvent.click(screen.getByRole('menuitem', { name: 'Fit to screen' }));
    expect(onCameraAction).toHaveBeenCalledWith('fit');
  });

  it('reports project and scope filter changes with the legacy field names', () => {
    const { onProjectChange, onScopeChange } = setup();
    openMenu();
    const project = screen.getByLabelText('Project') as HTMLInputElement;
    expect(project.name).toBe('projectFilter');
    fireEvent.change(project, { target: { value: 'atlas' } });
    expect(onProjectChange).toHaveBeenCalledWith('atlas');

    const scope = screen.getByLabelText('Scope') as HTMLSelectElement;
    expect(scope.name).toBe('scopeFilter');
    expect(Array.from(scope.options).map((option) => option.value)).toEqual([
      '',
      'project',
      'workspace',
    ]);
    fireEvent.change(scope, { target: { value: 'project' } });
    expect(onScopeChange).toHaveBeenCalledWith('project');
  });

  it('moves between items with ArrowDown and ArrowUp, cycling at the ends', () => {
    setup();
    openMenu();
    const neuralMap = screen.getByRole('menuitemradio', { name: /Neural map/ });
    const listView = screen.getByRole('menuitemradio', { name: /List view/ });
    expect(document.activeElement).toBe(neuralMap);

    fireEvent.keyDown(neuralMap, { key: 'ArrowDown' });
    expect(document.activeElement).toBe(listView);

    fireEvent.keyDown(listView, { key: 'ArrowUp' });
    expect(document.activeElement).toBe(neuralMap);

    fireEvent.keyDown(neuralMap, { key: 'ArrowUp' });
    expect(document.activeElement).toBe(screen.getByRole('menuitem', { name: 'Fit to screen' }));
  });

  it('reflects a restored list view in the checked radio', () => {
    setup({ prefs: { view: 'list', connectionsVisible: false, recentVisible: true, legendVisible: false } });
    openMenu();
    expect(screen.getByRole('menuitemradio', { name: /List view/ }).getAttribute('aria-checked')).toBe(
      'true',
    );
    expect(
      screen.getByRole('menuitemcheckbox', { name: /Show legend/ }).getAttribute('aria-checked'),
    ).toBe('false');
  });
});

describe('Memories display preference persistence', () => {
  it('scopes the storage key by principal with an anonymous fallback', () => {
    expect(memoriesDisplayStorageKey('p-1')).toBe('memory-atlas:memories-display:p-1:v1');
    expect(memoriesDisplayStorageKey(null)).toBe('memory-atlas:memories-display:anonymous:v1');
  });

  it('parses defensively field by field', () => {
    expect(parseMemoriesDisplayPrefs(null)).toEqual(DEFAULT_MEMORIES_DISPLAY_PREFS);
    expect(parseMemoriesDisplayPrefs('nope')).toEqual(DEFAULT_MEMORIES_DISPLAY_PREFS);
    expect(
      parseMemoriesDisplayPrefs({ view: 'list', legendVisible: false, recentVisible: 'yes' }),
    ).toEqual({ view: 'list', connectionsVisible: true, recentVisible: true, legendVisible: false });
    expect(parseMemoriesDisplayPrefs({ view: 'grid' })).toEqual(DEFAULT_MEMORIES_DISPLAY_PREFS);
  });

  it('round-trips only the four persisted fields through storage', () => {
    const key = memoriesDisplayStorageKey('p-9');
    const prefs: MemoriesDisplayPrefs = {
      view: 'list',
      connectionsVisible: false,
      recentVisible: false,
      legendVisible: true,
    };
    saveMemoriesDisplayPrefs(key, prefs);
    expect(JSON.parse(window.localStorage.getItem(key) ?? '{}')).toEqual(prefs);
    expect(loadMemoriesDisplayPrefs(key)).toEqual(prefs);
    expect(loadMemoriesDisplayPrefs(memoriesDisplayStorageKey('other-readonly'))).toEqual(
      DEFAULT_MEMORIES_DISPLAY_PREFS,
    );
  });

  it('falls back to defaults when stored JSON is corrupt', () => {
    const key = memoriesDisplayStorageKey('p-9');
    window.localStorage.setItem(key, '{broken');
    expect(loadMemoriesDisplayPrefs(key)).toEqual(DEFAULT_MEMORIES_DISPLAY_PREFS);
  });
});
