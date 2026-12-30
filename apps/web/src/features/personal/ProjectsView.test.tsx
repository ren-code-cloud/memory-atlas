import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { personalApi, PersonalApiError } from './api';
import { ProjectsView } from './ProjectsView';

let activeClient: QueryClient | null = null;

function renderProjects() {
  activeClient = new QueryClient({
    defaultOptions: {
      queries: { retry: false },
      mutations: { retry: false },
    },
  });
  return render(
    <QueryClientProvider client={activeClient}>
      <ProjectsView />
    </QueryClientProvider>,
  );
}

const READY_REPO = {
  status: 'ready' as const,
  repositoryId: 'repo-1',
  kind: 'user',
  schemaVersion: 2,
  storageLayout: 'v2',
  canProvision: false,
};

describe('ProjectsView (MA-DAILY-05)', () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.spyOn(personalApi, 'repository').mockResolvedValue(READY_REPO);
  });

  afterEach(() => {
    cleanup();
    activeClient?.clear();
    activeClient = null;
  });

  it('lists registered and historical projects, binds workspaces, and surfaces path collisions', async () => {
    vi.spyOn(personalApi, 'projects').mockResolvedValue({
      items: [
        {
          projectId: 'proj-alpha',
          displayName: 'Project Alpha',
          description: 'Core workspace',
          sharedScope: false,
          workspacePaths: ['c:/work/alpha'],
          memoryCount: 4,
          registered: true,
          createdAt: '2026-12-28T00:00:00Z',
          updatedAt: '2026-12-28T00:00:00Z',
        },
        {
          projectId: 'legacy-proj',
          displayName: 'legacy-proj',
          description: '',
          sharedScope: false,
          workspacePaths: [],
          memoryCount: 2,
          registered: false,
          createdAt: null,
          updatedAt: null,
        },
      ],
    });
    const bindSpy = vi
      .spyOn(personalApi, 'bindProjectWorkspace')
      .mockRejectedValueOnce(new PersonalApiError(409, 'conflict'));

    renderProjects();
    await waitFor(() => {
      expect(screen.getAllByText('Project Alpha').length).toBeGreaterThanOrEqual(1);
      expect(screen.getByText('historical')).toBeTruthy();
      expect(screen.getByText('c:/work/alpha')).toBeTruthy();
    });

    expect(screen.queryByLabelText('Full folder path')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Link folder' }));
    const input = screen.getByLabelText('Full folder path');
    fireEvent.change(input, { target: { value: 'C:\\Work\\Beta' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save folder' }));

    await waitFor(() => {
      expect(bindSpy).toHaveBeenCalledWith('proj-alpha', 'C:\\Work\\Beta');
      expect(screen.getByRole('alert')).toBeTruthy();
    });
  }, 15_000);

  it('keeps configuration collapsed and prevents creating over an existing project', async () => {
    const project = {
      projectId: 'demo',
      displayName: 'Demo',
      description: '',
      sharedScope: false,
      registered: true,
      workspacePaths: [],
      memoryCount: 0,
      createdAt: null,
      updatedAt: null,
    };
    vi.spyOn(personalApi, 'projects').mockResolvedValue({
      items: [project, { ...project, projectId: 'second', displayName: 'Second' }],
    });
    const save = vi.spyOn(personalApi, 'upsertProject').mockResolvedValue(project);
    renderProjects();
    const config = await screen.findByText('AI client configuration');
    expect(config.closest('details')?.open).toBe(false);
    fireEvent.click(screen.getByRole('button', { name: 'Link folder' }));
    fireEvent.change(screen.getByLabelText('Full folder path'), {
      target: { value: '/example' },
    });
    fireEvent.change(screen.getByLabelText('Find a project'), { target: { value: 'second' } });
    expect(screen.getByRole('heading', { name: 'Second' })).toBeTruthy();
    expect(screen.queryByLabelText('Full folder path')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: /New project/ }));
    expect((screen.getByRole('checkbox') as HTMLInputElement).checked).toBe(false);
    fireEvent.change(screen.getByLabelText('Project name'), { target: { value: 'New' } });
    fireEvent.change(screen.getByLabelText('Project ID'), { target: { value: 'demo' } });
    fireEvent.click(screen.getByRole('button', { name: 'Save project' }));
    expect(screen.getByRole('alert').textContent).toMatch(/already in use/);
    expect(save).not.toHaveBeenCalled();
  });

  it('registers a historical project with strict project isolation (sharedScope: false)', async () => {
    vi.spyOn(personalApi, 'projects').mockResolvedValue({
      items: [
        {
          projectId: 'legacy-proj',
          displayName: 'legacy-proj',
          description: '',
          sharedScope: false,
          workspacePaths: [],
          memoryCount: 2,
          registered: false,
          createdAt: null,
          updatedAt: null,
        },
      ],
    });
    const upsertSpy = vi.spyOn(personalApi, 'upsertProject').mockResolvedValue({
      projectId: 'legacy-proj',
      displayName: 'legacy-proj',
      description: '',
      sharedScope: false,
      workspacePaths: [],
      memoryCount: 2,
      registered: true,
      createdAt: '2026-12-28T00:00:00Z',
      updatedAt: '2026-12-28T00:00:00Z',
    });

    renderProjects();
    const registerButton = await screen.findByRole('button', {
      name: 'Register historical project',
    });
    fireEvent.click(registerButton);

    await waitFor(() => {
      expect(upsertSpy).toHaveBeenCalledWith({
        projectId: 'legacy-proj',
        displayName: 'legacy-proj',
        description: '',
        sharedScope: false,
      });
    });
  }, 15_000);
});
