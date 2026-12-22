import { AuthGate, AuthProvider } from '@/features/auth';
import { Shell } from '@/features/shell';
import { QueryProvider } from './providers/QueryProvider';

export default function App() {
  return (
    <QueryProvider>
      <AuthProvider>
        <AuthGate>
          <Shell />
        </AuthGate>
      </AuthProvider>
    </QueryProvider>
  );
}
