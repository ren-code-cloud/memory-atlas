import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from 'react';
import { IconButton } from '@/components/atoms/IconButton/IconButton';
import { CloseIcon, LogoutIcon, MenuIcon, MoonIcon, SunIcon } from '@/components/icons/icons';
import { useTheme } from '@/app/theme';
import { useAuth } from '@/features/auth';
import { useIsCompactViewport } from '@/hooks/useMediaQuery';
import { AuthMark } from '@/features/auth/AuthMark';
import { AccountView } from './AccountView';
import { OverviewView } from './OverviewView';
import { SessionsView } from './SessionsView';
import {
  ACCOUNT_NAV,
  PRIMARY_NAV,
  SECTION_TITLES,
  shortenIdentifier,
  type AppSection,
  type NavDestination,
} from './navigation';
import { useAppLocation } from './useAppLocation';
import styles from './Shell.module.css';

/** Authenticated application shell. It owns layout, navigation and account controls. */
export function Shell() {
  const { state, logout } = useAuth();
  const { theme, toggleTheme } = useTheme();
  const { section, navigate } = useAppLocation();
  const compact = useIsCompactViewport();
  const [drawerOpen, setDrawerOpen] = useState(false);
  const menuButtonRef = useRef<HTMLButtonElement>(null);
  const drawerRef = useRef<HTMLElement>(null);
  const closeButtonRef = useRef<HTMLButtonElement>(null);
  const mainRef = useRef<HTMLElement>(null);

  const open = drawerOpen && compact;

  const closeDrawer = useCallback((returnFocus: boolean) => {
    setDrawerOpen(false);
    if (returnFocus) menuButtonRef.current?.focus();
  }, []);

  // Opening moves focus into the drawer.
  useEffect(() => {
    if (open) closeButtonRef.current?.focus();
  }, [open]);

  // A wider viewport drops the drawer.
  useEffect(() => {
    if (!compact) setDrawerOpen(false);
  }, [compact]);

  // The drawer blocks background scrolling while it is open.
  useEffect(() => {
    if (!open) return;
    const previous = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    return () => {
      document.body.style.overflow = previous;
    };
  }, [open]);

  const onNavigate = useCallback(
    (next: AppSection) => {
      navigate(next);
      if (open) {
        setDrawerOpen(false);
        mainRef.current?.focus();
      }
    },
    [navigate, open],
  );

  const onDrawerKeyDown = (event: KeyboardEvent<HTMLElement>) => {
    if (event.key === 'Escape') {
      event.stopPropagation();
      closeDrawer(true);
      return;
    }
    if (event.key !== 'Tab') return;
    const focusable = drawerRef.current?.querySelectorAll<HTMLElement>(
      'a[href], button:not([disabled]), [tabindex]:not([tabindex="-1"])',
    );
    if (!focusable || focusable.length === 0) return;
    const first = focusable[0];
    const last = focusable[focusable.length - 1];
    if (event.shiftKey && document.activeElement === first) {
      event.preventDefault();
      last.focus();
    } else if (!event.shiftKey && document.activeElement === last) {
      event.preventDefault();
      first.focus();
    }
  };

  if (state.status !== 'authenticated') return null;
  const { principal } = state;
  const initial = principal.principalId.slice(0, 1).toUpperCase();

  return (
    <div className={`${styles.app} atmosphere`}>
      <a className={styles.skipLink} href="#main-content">
        Skip to content
      </a>

      <aside
        id="app-sidebar"
        ref={drawerRef}
        className={styles.sidebar}
        data-open={open}
        aria-label="Application navigation"
        role={open ? 'dialog' : undefined}
        aria-modal={open ? true : undefined}
        onKeyDown={open ? onDrawerKeyDown : undefined}
      >
        <div className={styles.sidebarHeader}>
          <div className={styles.brand}>
            <AuthMark size={22} />
            <span className={styles.brandName}>Memory Atlas</span>
          </div>
          {compact && (
            <button
              ref={closeButtonRef}
              type="button"
              className={styles.closeButton}
              aria-label="Close navigation"
              onClick={() => closeDrawer(true)}
            >
              <CloseIcon size={18} />
            </button>
          )}
        </div>

        <nav className={styles.nav} aria-label="Workspace">
          <p className={styles.navHeading}>Workspace</p>
          <ul className={styles.navList}>
            {PRIMARY_NAV.map((item) => (
              <NavRow
                key={item.id}
                item={item}
                current={section}
                onNavigate={onNavigate}
              />
            ))}
          </ul>
        </nav>

        <nav className={styles.nav} aria-label="Account navigation">
          <p className={styles.navHeading}>Account</p>
          <ul className={styles.navList}>
            {ACCOUNT_NAV.map((item) => (
              <NavRow
                key={item.id}
                item={item}
                current={section}
                onNavigate={onNavigate}
              />
            ))}
            <li>
              <button type="button" className={styles.navRow} onClick={() => void logout()}>
                <LogoutIcon size={18} />
                <span>Sign out</span>
              </button>
            </li>
          </ul>
        </nav>

        <div className={styles.sidebarFooter}>
          <p className={styles.sessionHint}>Signed in as</p>
          <p className={styles.sessionValue}>{shortenIdentifier(principal.principalId)}</p>
        </div>
      </aside>

      {open && (
        <div
          className={styles.backdrop}
          aria-hidden="true"
          onClick={() => closeDrawer(true)}
        />
      )}

      <div className={styles.workspace} aria-hidden={open ? true : undefined}>
        <header className={styles.topbar}>
          <button
            ref={menuButtonRef}
            type="button"
            className={styles.menuButton}
            aria-label="Open navigation"
            aria-expanded={open}
            aria-controls="app-sidebar"
            onClick={() => setDrawerOpen(true)}
          >
            <MenuIcon size={20} />
          </button>
          <h1 className={styles.pageTitle}>{SECTION_TITLES[section]}</h1>
          <div className={styles.topbarControls}>
            <IconButton
              label={theme === 'dark' ? 'Switch to light theme' : 'Switch to dark theme'}
              onClick={toggleTheme}
            >
              {theme === 'dark' ? <SunIcon size={18} /> : <MoonIcon size={18} />}
            </IconButton>
            <button
              type="button"
              className={styles.accountChip}
              onClick={() => onNavigate('account')}
              aria-label={`Account for ${principal.principalId}`}
            >
              <span className={styles.avatar} aria-hidden="true">
                {initial}
              </span>
              <span className={styles.accountName}>{shortenIdentifier(principal.principalId, 8, 3)}</span>
            </button>
            <IconButton label="Sign out" onClick={() => void logout()}>
              <LogoutIcon size={18} />
            </IconButton>
          </div>
        </header>

        <main id="main-content" ref={mainRef} className={styles.content} tabIndex={-1}>
          {section === 'overview' ? (
            <OverviewView onOpenAccount={() => onNavigate('account')} />
          ) : section === 'account' ? (
            <AccountView />
          ) : (
            <SessionsView />
          )}
        </main>
      </div>
    </div>
  );
}

function NavRow({
  item,
  current,
  onNavigate,
}: {
  item: NavDestination;
  current: AppSection;
  onNavigate: (section: AppSection) => void;
}) {
  const Icon = item.icon;

  if (item.section) {
    const active = item.section === current;
    return (
      <li>
        <a
          href={`#/${item.section}`}
          className={styles.navRow}
          data-active={active}
          aria-current={active ? 'page' : undefined}
          onClick={(event) => {
            event.preventDefault();
            onNavigate(item.section as AppSection);
          }}
        >
          <Icon size={18} />
          <span>{item.label}</span>
        </a>
      </li>
    );
  }

  const reasonId = `nav-${item.id}-reason`;
  return (
    <li>
      <button
        type="button"
        className={styles.navRow}
        data-unavailable="true"
        aria-disabled="true"
        aria-describedby={reasonId}
        title={item.unavailableReason}
        onClick={(event) => event.preventDefault()}
      >
        <Icon size={18} />
        <span>{item.label}</span>
        <span className={styles.soon}>Unavailable</span>
      </button>
      <span id={reasonId} className="visually-hidden">
        {item.unavailableReason}
      </span>
    </li>
  );
}
