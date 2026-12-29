import { useEffect, useId, useRef, useState, type KeyboardEvent } from 'react';
import { createPortal } from 'react-dom';
import { EllipsisIcon } from '@/components/icons/icons';
import {
  dispatchCameraAction,
  type CameraAction,
} from '@/components/organisms/BrainVisualization/cameraBus';
import { useIsCompactViewport } from '@/hooks/useMediaQuery';
import type { MemoryScope, RelationshipOrigin } from './types';
import styles from './personal.module.css';

/**
 * Persisted Memories display preferences. This is the complete persisted
 * shape: project, scope, search text, selection and dialog state are
 * session-only and never written to storage.
 */
export interface MemoriesDisplayPrefs {
  view: 'map' | 'list';
  connectionsVisible: boolean;
  recentVisible: boolean;
  legendVisible: boolean;
}

export const DEFAULT_MEMORIES_DISPLAY_PREFS: MemoriesDisplayPrefs = {
  view: 'map',
  connectionsVisible: true,
  recentVisible: true,
  legendVisible: true,
};

export function memoriesDisplayStorageKey(principalId: string | null): string {
  return `memory-atlas:memories-display:${principalId ?? 'anonymous'}:v1`;
}

/** Field-wise defensive parse: each field falls back to its default alone. */
export function parseMemoriesDisplayPrefs(raw: unknown): MemoriesDisplayPrefs {
  const prefs = { ...DEFAULT_MEMORIES_DISPLAY_PREFS };
  if (!raw || typeof raw !== 'object') return prefs;
  const record = raw as Record<string, unknown>;
  if (record.view === 'map' || record.view === 'list') prefs.view = record.view;
  if (typeof record.connectionsVisible === 'boolean') {
    prefs.connectionsVisible = record.connectionsVisible;
  }
  if (typeof record.recentVisible === 'boolean') prefs.recentVisible = record.recentVisible;
  if (typeof record.legendVisible === 'boolean') prefs.legendVisible = record.legendVisible;
  return prefs;
}

export function loadMemoriesDisplayPrefs(key: string): MemoriesDisplayPrefs {
  try {
    const raw = window.localStorage.getItem(key);
    if (!raw) return { ...DEFAULT_MEMORIES_DISPLAY_PREFS };
    return parseMemoriesDisplayPrefs(JSON.parse(raw) as unknown);
  } catch {
    return { ...DEFAULT_MEMORIES_DISPLAY_PREFS };
  }
}

export function saveMemoriesDisplayPrefs(key: string, prefs: MemoriesDisplayPrefs): void {
  try {
    window.localStorage.setItem(key, JSON.stringify(prefs));
  } catch {
    // Storage can be unavailable (private mode, quota). Preferences are a
    // convenience, never a reason to break the workspace.
  }
}

interface MemoriesMenuProps {
  prefs: MemoriesDisplayPrefs;
  /** Active project/scope filter count, announced on the trigger. */
  activeFilterCount: number;
  projectId: string;
  scope: '' | MemoryScope;
  relationshipOrigin?: RelationshipOrigin;
  onPrefsChange: (patch: Partial<MemoriesDisplayPrefs>) => void;
  onProjectChange: (value: string) => void;
  onScopeChange: (scope: '' | MemoryScope) => void;
  onRelationshipOriginChange?: (origin: RelationshipOrigin) => void;
  /** Injectable for tests; defaults to the camera bus (BrainControls precedent). */
  onCameraAction?: (action: CameraAction) => void;
}

const FOCUSABLE_SELECTOR = 'button:not([disabled]), input:not([disabled]), select:not([disabled])';

/**
 * The Memories ellipsis menu: view, filters, display toggles and camera
 * actions in one anchored dropdown. On compact viewports the panel becomes
 * a bottom sheet. The panel portals to the document body so the sticky
 * topbar's backdrop-filter cannot become its containing block.
 */
export function MemoriesMenu({
  prefs,
  activeFilterCount,
  projectId,
  scope,
  relationshipOrigin = 'all',
  onPrefsChange,
  onProjectChange,
  onScopeChange,
  onRelationshipOriginChange,
  onCameraAction = dispatchCameraAction,
}: MemoriesMenuProps) {
  const [open, setOpen] = useState(false);
  const [anchor, setAnchor] = useState<{ top: number; right: number } | null>(null);
  const compact = useIsCompactViewport();
  const menuId = useId();
  const wrapRef = useRef<HTMLDivElement>(null);
  const triggerRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);

  const close = (returnFocus: boolean) => {
    setOpen(false);
    if (returnFocus) triggerRef.current?.focus();
  };

  const toggle = () => {
    setOpen((value) => {
      if (!value) {
        const rect = triggerRef.current?.getBoundingClientRect();
        if (rect) setAnchor({ top: rect.bottom + 8, right: window.innerWidth - rect.right });
      }
      return !value;
    });
  };

  // Opening moves focus to the checked view radio (or the first item).
  useEffect(() => {
    if (!open) return;
    const panel = panelRef.current;
    if (!panel) return;
    const checked = panel.querySelector<HTMLElement>('[role="menuitemradio"][aria-checked="true"]');
    (checked ?? panel.querySelector<HTMLElement>(FOCUSABLE_SELECTOR))?.focus();
  }, [open]);

  // Keep the desktop panel anchored to the trigger across resizes.
  useEffect(() => {
    if (!open || compact) return;
    const update = () => {
      const rect = triggerRef.current?.getBoundingClientRect();
      if (rect) setAnchor({ top: rect.bottom + 8, right: window.innerWidth - rect.right });
    };
    update();
    window.addEventListener('resize', update);
    return () => window.removeEventListener('resize', update);
  }, [open, compact]);

  // A pointerdown outside the trigger and panel closes the menu.
  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node;
      if (wrapRef.current?.contains(target) || panelRef.current?.contains(target)) return;
      setOpen(false);
    };
    document.addEventListener('pointerdown', onPointerDown);
    return () => document.removeEventListener('pointerdown', onPointerDown);
  }, [open]);

  const focusables = () =>
    Array.from(panelRef.current?.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR) ?? []);

  const onMenuKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'Escape') {
      event.preventDefault();
      close(true);
      return;
    }
    if (event.key !== 'ArrowDown' && event.key !== 'ArrowUp') return;
    const items = focusables();
    if (items.length === 0) return;
    event.preventDefault();
    const index = items.indexOf(document.activeElement as HTMLElement);
    const next =
      event.key === 'ArrowDown'
        ? (index + 1) % items.length
        : index <= 0
          ? items.length - 1
          : index - 1;
    items[next]?.focus();
  };

  const selectView = (view: MemoriesDisplayPrefs['view']) => {
    onPrefsChange({ view });
    close(true);
  };

  const runCameraAction = (action: CameraAction) => {
    onCameraAction(action);
  };

  const triggerLabel =
    activeFilterCount > 0
      ? `Memories options, ${activeFilterCount} filter${activeFilterCount === 1 ? '' : 's'} active`
      : 'Memories options';

  const panel = (
    <div
      ref={panelRef}
      id={menuId}
      role="menu"
      aria-label="Memories options"
      className={styles.menuPanel}
      style={compact || !anchor ? undefined : { top: anchor.top, right: anchor.right }}
      onKeyDown={onMenuKeyDown}
    >
      <div className={styles.menuSection} role="group" aria-label="View">
        <p className={styles.menuSectionLabel}>View</p>
        <button
          type="button"
          role="menuitemradio"
          aria-checked={prefs.view === 'map'}
          data-checked={prefs.view === 'map'}
          className={styles.menuItem}
          onClick={() => selectView('map')}
        >
          <span>Neural map</span>
          <span className={styles.menuItemState} aria-hidden="true">
            {prefs.view === 'map' ? '✓' : ''}
          </span>
        </button>
        <button
          type="button"
          role="menuitemradio"
          aria-checked={prefs.view === 'list'}
          data-checked={prefs.view === 'list'}
          className={styles.menuItem}
          onClick={() => selectView('list')}
        >
          <span>List view</span>
          <span className={styles.menuItemState} aria-hidden="true">
            {prefs.view === 'list' ? '✓' : ''}
          </span>
        </button>
      </div>

      <div className={styles.menuSection} role="group" aria-label="Filters">
        <p className={styles.menuSectionLabel}>Filters</p>
        <div className={styles.menuField}>
          <label className={styles.fieldLabel} htmlFor={`${menuId}-project`}>
            Project
          </label>
          <input
            id={`${menuId}-project`}
            name="projectFilter"
            className={styles.input}
            value={projectId}
            onChange={(event) => onProjectChange(event.target.value)}
            placeholder="all projects"
          />
        </div>
        <div className={styles.menuField}>
          <label className={styles.fieldLabel} htmlFor={`${menuId}-scope`}>
            Scope
          </label>
          <select
            id={`${menuId}-scope`}
            name="scopeFilter"
            className={styles.select}
            value={scope}
            onChange={(event) => onScopeChange(event.target.value as '' | MemoryScope)}
          >
            <option value="">all</option>
            <option value="project">project</option>
            <option value="workspace">workspace</option>
          </select>
        </div>
        {onRelationshipOriginChange && (
          <div className={styles.menuField}>
            <label className={styles.fieldLabel} htmlFor={`${menuId}-relationships`}>
              Relationships
            </label>
            <select
              id={`${menuId}-relationships`}
              name="relationshipOriginFilter"
              className={styles.select}
              value={relationshipOrigin}
              onChange={(event) =>
                onRelationshipOriginChange(event.target.value as RelationshipOrigin)
              }
            >
              <option value="all">Confirmed + inferred</option>
              <option value="confirmed">Confirmed only</option>
              <option value="inferred">Inferred only</option>
            </select>
          </div>
        )}
      </div>

      <div className={styles.menuSection} role="group" aria-label="Display">
        <p className={styles.menuSectionLabel}>Display</p>
        <button
          type="button"
          role="menuitemcheckbox"
          aria-checked={prefs.connectionsVisible}
          data-checked={prefs.connectionsVisible}
          className={styles.menuItem}
          onClick={() => onPrefsChange({ connectionsVisible: !prefs.connectionsVisible })}
        >
          <span>Show connections</span>
          <span className={styles.menuItemState} aria-hidden="true">
            {prefs.connectionsVisible ? '✓' : ''}
          </span>
        </button>
        <button
          type="button"
          role="menuitemcheckbox"
          aria-checked={prefs.recentVisible}
          data-checked={prefs.recentVisible}
          className={styles.menuItem}
          onClick={() => onPrefsChange({ recentVisible: !prefs.recentVisible })}
        >
          <span>Show recent memories</span>
          <span className={styles.menuItemState} aria-hidden="true">
            {prefs.recentVisible ? '✓' : ''}
          </span>
        </button>
        <button
          type="button"
          role="menuitemcheckbox"
          aria-checked={prefs.legendVisible}
          data-checked={prefs.legendVisible}
          className={styles.menuItem}
          onClick={() => onPrefsChange({ legendVisible: !prefs.legendVisible })}
        >
          <span>Show legend</span>
          <span className={styles.menuItemState} aria-hidden="true">
            {prefs.legendVisible ? '✓' : ''}
          </span>
        </button>
      </div>

      <div className={styles.menuSection} role="group" aria-label="Camera">
        <p className={styles.menuSectionLabel}>Camera</p>
        <button
          type="button"
          role="menuitem"
          className={styles.menuItem}
          onClick={() => runCameraAction('reset')}
        >
          <span>Reset view</span>
        </button>
        <button
          type="button"
          role="menuitem"
          className={styles.menuItem}
          onClick={() => runCameraAction('fit')}
        >
          <span>Fit to screen</span>
        </button>
      </div>
    </div>
  );

  return (
    <div ref={wrapRef} className={styles.menuWrap}>
      <button
        ref={triggerRef}
        type="button"
        className={styles.menuTrigger}
        aria-label={triggerLabel}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-controls={menuId}
        onClick={toggle}
      >
        <EllipsisIcon size={20} />
      </button>
      {open && createPortal(panel, document.body)}
    </div>
  );
}
