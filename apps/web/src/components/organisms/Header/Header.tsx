import { Button } from '@/components/atoms/Button/Button';
import { MoonIcon, SunIcon } from '@/components/icons/icons';
import { useTheme } from '@/app/theme';
import styles from './Header.module.css';

interface HeaderProps {
  hasSelection: boolean;
  onExplore: () => void;
  onTimeline: () => void;
  connectionsVisible: boolean;
  onToggleConnections: () => void;
  onOpenSearch: () => void;
  /** Opens the captured-session archive. */
  onOpenArchive?: () => void;
  /** Opens the anytime information feed. */
  onFeed?: () => void;
}

export function Header({
  hasSelection,
  onExplore,
  onTimeline,
  connectionsVisible,
  onToggleConnections,
  onOpenSearch,
  onOpenArchive,
  onFeed,
}: HeaderProps) {
  const isMac = navigator.platform.toLowerCase().includes('mac');
  const { theme, toggleTheme } = useTheme();

  return (
    <header className={styles.header}>
      <div className={styles.brand}>
        <LogoMark />
        <span className={styles.name}>Memory Atlas</span>
        <span className={styles.phase}>Prototype</span>
      </div>

      <nav className={styles.nav} aria-label="Explorer views">
        <Button variant="ghost" aria-current={!hasSelection} onClick={onExplore}>
          Explore
        </Button>
        <Button variant="ghost" onClick={onTimeline}>
          Timeline
        </Button>
        <Button
          variant="ghost"
          aria-pressed={connectionsVisible}
          onClick={onToggleConnections}
        >
          Connections
        </Button>
        {onOpenArchive && (
          <Button variant="ghost" onClick={onOpenArchive}>
            Archive
          </Button>
        )}
        {onFeed && (
          <Button variant="ghost" onClick={onFeed}>
            Feed Atlas
          </Button>
        )}
      </nav>

      <div className={styles.actions}>
        <button type="button" className={styles.searchTrigger} onClick={onOpenSearch}>
          <span>Search memory</span>
          <kbd>{isMac ? '⌘K' : 'Ctrl K'}</kbd>
        </button>
        <button
          type="button"
          className={styles.themeToggle}
          onClick={toggleTheme}
          aria-label={theme === 'dark' ? 'Switch to light theme' : 'Switch to dark theme'}
          title={theme === 'dark' ? 'Light mode' : 'Dark mode'}
        >
          {theme === 'dark' ? <SunIcon size={15} /> : <MoonIcon size={15} />}
        </button>
        <span
          className={styles.avatar}
          role="img"
          aria-label="Signed in as local user"
        >
          DA
        </span>
      </div>
    </header>
  );
}

function LogoMark() {
  return (
    <svg width="26" height="26" viewBox="0 0 26 26" aria-hidden="true" focusable="false">
      <g stroke="currentColor" strokeWidth="1.4" fill="none">
        <path d="M13 5.5 5 19h16z" strokeLinejoin="round" opacity="0.45" />
        <circle cx="13" cy="5.5" r="2.4" fill="var(--color-accent)" stroke="none" />
        <circle cx="5" cy="19" r="2.2" fill="currentColor" stroke="none" />
        <circle cx="21" cy="19" r="2.2" fill="currentColor" stroke="none" />
      </g>
    </svg>
  );
}
