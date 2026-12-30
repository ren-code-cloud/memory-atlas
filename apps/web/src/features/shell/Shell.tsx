import { useCallback, useEffect, useRef, useState, type KeyboardEvent } from 'react';
import { IconButton } from '@/components/atoms/IconButton/IconButton';
import { CloseIcon, LogoutIcon, MenuIcon, MoonIcon, SunIcon } from '@/components/icons/icons';
import { PageInfo } from '@/components/molecules/PageInfo/PageInfo';
import { useTheme } from '@/app/theme';
import { useAuth } from '@/features/auth';
import { useIsCompactViewport } from '@/hooks/useMediaQuery';
import { AuthMark } from '@/features/auth/AuthMark';
import {
  ArchiveView,
  Dashboard,
  MemoriesView,
  ProjectsView,
  ProposalsView,
  SearchView,
  clearArchiveLog,
  useAgentProposalsQuery,
  useRepositoryQuery,
} from '@/features/personal';
import { AccountView } from './AccountView';
import { SessionsView } from './SessionsView';
import {
  ACCOUNT_NAV,
  PRIMARY_NAV,
  SECTION_TITLES,
  type AppSection,
  type NavDestination,
} from './navigation';
import { PAGE_HELP } from './pageHelp';
import { useAppLocation } from './useAppLocation';
import styles from './Shell.module.css';

/** Authenticated application shell. It owns layout, navigation and account controls. */
export function Shell() {
  const { state, logout } = useAuth();
  const { theme, toggleTheme } = useTheme();
  const { section, detail, navigate } = useAppLocation();
  // Overview handoffs are transient. Never put proposal tokens or searches in URLs.
  const [handoff, setHandoff] = useState<{ page: 'search' | 'proposals'; value: string } | null>(null);
  useEffect(() => {
    setHandoff(current => current?.page === section ? current : null);
  }, [section]);
  const compact = useIsCompactViewport();
  const [drawerOpen, setDrawerOpen] = useState(false);
  const menuButtonRef = useRef<HTMLButtonElement>(null);
  const drawerRef = useRef<HTMLElement>(null);
  const closeButtonRef = useRef<HTMLButtonElement>(null);
  const mainRef = useRef<HTMLElement>(null);
  const authenticated = state.status === 'authenticated';
  const repository = useRepositoryQuery();
  const pendingProposals = useAgentProposalsQuery(
    authenticated && repository.data?.status === 'ready',
  );
  const pendingCount = pendingProposals.data?.pendingCount ?? 0;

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
    (next: AppSection, nextDetail?: string | null) => {
      navigate(next, nextDetail);
      if (open) {
        setDrawerOpen(false);
        mainRef.current?.focus();
      }
    },
    [navigate, open],
  );

  const onLogout = useCallback(() => {
    // Never let archived identifiers or other personal client state survive
    // a sign out.
    clearArchiveLog();
    void logout();
  }, [logout]);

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

  const memoriesLocked = section === 'memories';

  return (
    <div className={`${styles.app} atmosphere${memoriesLocked ? ` ${styles.appLocked}` : ''}`}>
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
            <AuthMark size={32} />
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
          <ul className={styles.navList}>
            {PRIMARY_NAV.map((item) => (
              <NavRow
                key={item.id}
                item={item}
                current={section}
                badge={item.section === 'proposals' && pendingCount > 0 ? pendingCount : undefined}
                onNavigate={onNavigate}
              />
            ))}
          </ul>
        </nav>

        <nav className={styles.nav} aria-label="Account navigation">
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
              <button type="button" className={styles.navRow} onClick={onLogout}>
                <LogoutIcon size={18} />
                <span>Sign out</span>
              </button>
            </li>
          </ul>
        </nav>
      </aside>

      {open && (
        <div
          className={styles.backdrop}
          aria-hidden="true"
          onClick={() => closeDrawer(true)}
        />
      )}

      <div
        className={`${styles.workspace}${memoriesLocked ? ` ${styles.workspaceLocked}` : ''}`}
        aria-hidden={open ? true : undefined}
      >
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
          <div className={styles.titleGroup}>
            <h1 className={styles.pageTitle}>{SECTION_TITLES[section]}</h1>
            <PageInfo
              title={PAGE_HELP[section].title}
              label={PAGE_HELP[section].label}
              description={PAGE_HELP[section].description}
              routeKey={`${section}:${open ? 'drawer' : 'main'}`}
            />
          </div>
          {memoriesLocked && <div id="memories-search" className={styles.memorySearch} />}
          <div className={styles.topbarControls}>
            {section === 'memories' && (
              <div id="memories-header-actions" className={styles.headerActions} />
            )}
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
            </button>
          </div>
        </header>

        <main
          id="main-content"
          ref={mainRef}
          className={`${styles.content} ${section === 'overview' ? styles.overview : section === 'proposals' ? styles.proposals : ''}${memoriesLocked ? ` ${styles.contentLocked}` : ''}`}
          tabIndex={-1}
        >
          {section === 'overview' ? (
            <Dashboard onNavigate={(page, value) => {
              if (value && (page === 'search' || page === 'proposals')) {
                setHandoff({page, value});
                onNavigate(page);
              } else onNavigate(page, value);
            }} />
          ) : section === 'memories' ? (
            <MemoriesView
              initialMemoryId={detail}
              onOpenArchive={() => onNavigate('archive')}
            />
          ) : section === 'proposals' ? (
            <ProposalsView initialToken={handoff?.page === 'proposals' ? handoff.value : undefined} onOpenMemory={(id) => onNavigate('memories', id)} />
          ) : section === 'search' ? (
            <SearchView initialQuery={handoff?.page === 'search' ? handoff.value : undefined} />
          ) : section === 'projects' ? (
            <ProjectsView />
          ) : section === 'archive' ? (
            <ArchiveView />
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
  badge,
  onNavigate,
}: {
  item: NavDestination;
  current: AppSection;
  badge?: number;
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
          {badge !== undefined && badge > 0 && (
            <span className={styles.navBadge} aria-label={`${badge} pending`}>
              {badge}
            </span>
          )}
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
