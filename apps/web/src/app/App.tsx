import { useState } from 'react';
import { MemoryExplorerPage } from '@/pages/MemoryExplorerPage';
import { ArchiveView } from '@/features/archive/ArchiveView';
import { QueryProvider } from './providers/QueryProvider';

type View = 'explorer' | 'archive';

export default function App() {
  const [view, setView] = useState<View>('explorer');

  if (view === 'archive') {
    return (
      <QueryProvider>
        <ArchiveView onBack={() => setView('explorer')} />
      </QueryProvider>
    );
  }

  return (
    <QueryProvider>
      <MemoryExplorerPage onOpenArchive={() => setView('archive')} />
    </QueryProvider>
  );
}
