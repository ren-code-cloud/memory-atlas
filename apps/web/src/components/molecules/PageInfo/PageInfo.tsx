import {
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useRef,
  useState,
  type FocusEvent,
  type KeyboardEvent,
  type PointerEvent as ReactPointerEvent,
} from 'react';
import { createPortal } from 'react-dom';
import { InfoCircleIcon } from '@/components/icons/icons';
import styles from './PageInfo.module.css';

type DisclosureState =
  | { mode: 'closed' }
  | { mode: 'hover' }
  | { mode: 'focus' }
  | { mode: 'pinned' };

const COMPETING_OVERLAY_SELECTOR =
  '[role="dialog"][aria-modal="true"], [role="menu"]';

export interface PopoverRectLike {
  top: number;
  bottom: number;
  left: number;
  right: number;
  width: number;
  height: number;
}

export interface PopoverPosition {
  top: number;
  left: number;
  placement: 'bottom' | 'top';
}

export function computePopoverPosition(
  triggerRect: PopoverRectLike,
  popoverSize: { width: number; height: number },
  viewport: { width: number; height: number },
  gap = 8,
  margin = 12,
): PopoverPosition {
  const maxLeft = Math.max(margin, viewport.width - margin - popoverSize.width);
  const left = Math.min(Math.max(triggerRect.left, margin), maxLeft);

  const belowTop = triggerRect.bottom + gap;
  const aboveTop = triggerRect.top - gap - popoverSize.height;
  const overflowsBottom = belowTop + popoverSize.height > viewport.height - margin;

  if (overflowsBottom && aboveTop >= margin) {
    return {
      top: aboveTop,
      left,
      placement: 'top',
    };
  }

  const maxTop = Math.max(margin, viewport.height - margin - popoverSize.height);
  const top = Math.min(Math.max(belowTop, margin), maxTop);

  return {
    top,
    left,
    placement: 'bottom',
  };
}

function competingOverlayOpen(): boolean {
  return document.querySelector(COMPETING_OVERLAY_SELECTOR) !== null;
}

function isInsideCompetingOverlay(node: EventTarget | null): boolean {
  return node instanceof Element && node.closest(COMPETING_OVERLAY_SELECTOR) !== null;
}

export interface PageInfoProps {
  title: string;
  label: string;
  description: string;
  routeKey?: string;
  hoverDelayMs?: number;
  closeDelayMs?: number;
}

export function PageInfo({
  title,
  label,
  description,
  routeKey,
  hoverDelayMs = 250,
  closeDelayMs = 160,
}: PageInfoProps) {
  const [disclosure, setDisclosure] = useState<DisclosureState>({ mode: 'closed' });
  const [position, setPosition] = useState<PopoverPosition>({
    top: 0,
    left: 12,
    placement: 'bottom',
  });

  const triggerRef = useRef<HTMLButtonElement>(null);
  const popoverRef = useRef<HTMLDivElement>(null);
  const hoverTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const closeTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
  const pointerDownRef = useRef(false);
  const suppressFocusOpenRef = useRef(false);
  const disclosureRef = useRef(disclosure);
  disclosureRef.current = disclosure;

  const baseId = useId();
  const popoverId = `${baseId}-popover`;
  const titleId = `${baseId}-title`;
  const descriptionId = `${baseId}-description`;

  const open = disclosure.mode !== 'closed';
  const pinned = disclosure.mode === 'pinned';

  const contextKey = `${routeKey ?? ''}|${title}|${description}`;
  const [seenContextKey, setSeenContextKey] = useState(contextKey);

  const clearHoverTimer = useCallback(() => {
    if (hoverTimerRef.current !== null) {
      clearTimeout(hoverTimerRef.current);
      hoverTimerRef.current = null;
    }
  }, []);

  const clearCloseTimer = useCallback(() => {
    if (closeTimerRef.current !== null) {
      clearTimeout(closeTimerRef.current);
      closeTimerRef.current = null;
    }
  }, []);

  const clearTimers = useCallback(() => {
    clearHoverTimer();
    clearCloseTimer();
  }, [clearHoverTimer, clearCloseTimer]);

  // State, not a ref: Strict Mode replays render, and a ref would skip the close.
  if (seenContextKey !== contextKey) {
    setSeenContextKey(contextKey);
    clearTimers();
    if (disclosure.mode !== 'closed') {
      setDisclosure({ mode: 'closed' });
    }
  }

  const scheduleCloseFromHover = useCallback(() => {
    clearCloseTimer();
    closeTimerRef.current = setTimeout(() => {
      closeTimerRef.current = null;
      setDisclosure((prev) => (prev.mode === 'hover' ? { mode: 'closed' } : prev));
    }, closeDelayMs);
  }, [clearCloseTimer, closeDelayMs]);

  const togglePinned = useCallback(() => {
    clearTimers();
    pointerDownRef.current = false;
    setDisclosure((prev) =>
      prev.mode === 'pinned' ? { mode: 'closed' } : { mode: 'pinned' },
    );
  }, [clearTimers]);

  useEffect(() => {
    const resetPointerDown = () => {
      pointerDownRef.current = false;
    };
    window.addEventListener('pointerup', resetPointerDown);
    window.addEventListener('pointercancel', resetPointerDown);
    return () => {
      window.removeEventListener('pointerup', resetPointerDown);
      window.removeEventListener('pointercancel', resetPointerDown);
      clearTimers();
    };
  }, [clearTimers]);

  useEffect(() => {
    if (!open) return;

    const handleKeyDown = (event: globalThis.KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      const active = document.activeElement;
      const competingOwnsEscape =
        event.defaultPrevented ||
        (isInsideCompetingOverlay(active) &&
          !triggerRef.current?.contains(active) &&
          !popoverRef.current?.contains(active));
      const mode = disclosureRef.current.mode;
      const triggerHasFocus = document.activeElement === triggerRef.current;
      clearTimers();
      setDisclosure({ mode: 'closed' });
      if (competingOwnsEscape) return;
      if (mode === 'hover' && !triggerHasFocus) return;
      suppressFocusOpenRef.current = true;
      triggerRef.current?.focus();
      suppressFocusOpenRef.current = false;
    };

    const handlePointerDown = (event: globalThis.PointerEvent) => {
      const target = event.target;
      if (
        target instanceof Node &&
        (triggerRef.current?.contains(target) || popoverRef.current?.contains(target))
      ) {
        return;
      }
      clearTimers();
      setDisclosure({ mode: 'closed' });
    };

    const handleFocusIn = (event: globalThis.FocusEvent) => {
      const target = event.target;
      if (
        target instanceof Node &&
        (triggerRef.current?.contains(target) || popoverRef.current?.contains(target))
      ) {
        return;
      }
      if (isInsideCompetingOverlay(target)) {
        clearTimers();
        setDisclosure({ mode: 'closed' });
      }
    };

    document.addEventListener('keydown', handleKeyDown);
    document.addEventListener('pointerdown', handlePointerDown);
    document.addEventListener('focusin', handleFocusIn);
    return () => {
      document.removeEventListener('keydown', handleKeyDown);
      document.removeEventListener('pointerdown', handlePointerDown);
      document.removeEventListener('focusin', handleFocusIn);
    };
  }, [open, clearTimers]);

  useLayoutEffect(() => {
    if (!open) return;

    const updatePosition = () => {
      const trigger = triggerRef.current;
      const popover = popoverRef.current;
      if (!trigger || !popover) return;
      const triggerRect = trigger.getBoundingClientRect();
      const popoverRect = popover.getBoundingClientRect();
      const next = computePopoverPosition(
        triggerRect,
        { width: popoverRect.width, height: popoverRect.height },
        { width: window.innerWidth, height: window.innerHeight },
      );
      setPosition((prev) =>
        prev.top === next.top &&
        prev.left === next.left &&
        prev.placement === next.placement
          ? prev
          : next,
      );
    };

    updatePosition();
    window.addEventListener('resize', updatePosition);
    window.addEventListener('scroll', updatePosition, { capture: true, passive: true });

    let observer: ResizeObserver | null = null;
    if (typeof ResizeObserver !== 'undefined') {
      observer = new ResizeObserver(updatePosition);
      if (triggerRef.current) observer.observe(triggerRef.current);
      if (popoverRef.current) observer.observe(popoverRef.current);
    }

    return () => {
      window.removeEventListener('resize', updatePosition);
      window.removeEventListener('scroll', updatePosition, true);
      observer?.disconnect();
    };
  }, [open, title, description, routeKey]);

  const handleTriggerPointerDown = () => {
    pointerDownRef.current = true;
  };

  const handleTriggerPointerEnter = (event: ReactPointerEvent<HTMLButtonElement>) => {
    if (event.pointerType === 'touch') return;
    if (competingOverlayOpen()) return;
    clearCloseTimer();
    if (disclosure.mode !== 'closed') return;
    clearHoverTimer();
    hoverTimerRef.current = setTimeout(() => {
      hoverTimerRef.current = null;
      if (competingOverlayOpen()) return;
      setDisclosure((prev) => (prev.mode === 'closed' ? { mode: 'hover' } : prev));
    }, hoverDelayMs);
  };

  const handleTriggerPointerLeave = (event: ReactPointerEvent<HTMLButtonElement>) => {
    if (event.pointerType === 'touch') return;
    clearHoverTimer();
    if (disclosure.mode === 'hover') {
      scheduleCloseFromHover();
    }
  };

  const handleTriggerFocus = () => {
    if (suppressFocusOpenRef.current || pointerDownRef.current) return;
    clearTimers();
    setDisclosure((prev) =>
      prev.mode === 'closed' || prev.mode === 'hover' ? { mode: 'focus' } : prev,
    );
  };

  const handleBlur = (event: FocusEvent<HTMLElement>) => {
    const next = event.relatedTarget;
    if (
      next instanceof Node &&
      (triggerRef.current?.contains(next) || popoverRef.current?.contains(next))
    ) {
      return;
    }
    setDisclosure((prev) => (prev.mode === 'focus' ? { mode: 'closed' } : prev));
  };

  const handleTriggerKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
    if (event.repeat) return;
    if (event.key === 'Enter' || event.key === ' ') {
      event.preventDefault();
      togglePinned();
    }
  };

  const handlePopoverPointerEnter = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.pointerType === 'touch') return;
    clearCloseTimer();
  };

  const handlePopoverPointerLeave = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.pointerType === 'touch') return;
    if (disclosure.mode === 'hover') {
      scheduleCloseFromHover();
    }
  };

  return (
    <>
      <button
        ref={triggerRef}
        type="button"
        className={styles.trigger}
        aria-label={label}
        aria-haspopup="dialog"
        aria-expanded={open}
        aria-controls={open ? popoverId : undefined}
        aria-describedby={open ? descriptionId : undefined}
        onPointerDown={handleTriggerPointerDown}
        onPointerEnter={handleTriggerPointerEnter}
        onPointerLeave={handleTriggerPointerLeave}
        onFocus={handleTriggerFocus}
        onBlur={handleBlur}
        onClick={togglePinned}
        onKeyDown={handleTriggerKeyDown}
      >
        <InfoCircleIcon size={17} />
      </button>

      {open &&
        createPortal(
          <div
            ref={popoverRef}
            id={popoverId}
            role="dialog"
            aria-modal="false"
            aria-labelledby={titleId}
            aria-describedby={descriptionId}
            data-page-info="true"
            data-placement={position.placement}
            data-pinned={pinned ? 'true' : undefined}
            tabIndex={-1}
            className={styles.popover}
            style={{ top: `${position.top}px`, left: `${position.left}px` }}
            onPointerEnter={handlePopoverPointerEnter}
            onPointerLeave={handlePopoverPointerLeave}
            onBlur={handleBlur}
          >
            <p id={titleId} className={styles.title}>
              {title}
            </p>
            <p id={descriptionId} className={styles.description}>
              {description}
            </p>
          </div>,
          document.body,
        )}
    </>
  );
}
