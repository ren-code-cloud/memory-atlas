import { QueryClient, QueryClientProvider } from '@tanstack/react-query';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { afterEach, expect, it, vi } from 'vitest';
import { MemoryForm } from './MemoryForm';
import { personalApi } from './api';

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it('waits for submission to validate and keeps the draft intact across preview', async () => {
  vi.spyOn(personalApi, 'projects').mockResolvedValue({ items: [] });
  const prepare = vi.spyOn(personalApi, 'createMemory').mockRejectedValue(new Error('offline'));
  const onProposal = vi.fn();
  const client = new QueryClient({ defaultOptions: { mutations: { retry: false } } });
  render(
    <QueryClientProvider client={client}>
      <MemoryForm mode="create" onClose={vi.fn()} onProposal={onProposal} />
    </QueryClientProvider>,
  );
  expect(screen.queryByRole('alert')).toBeNull();
  const button = screen.getByRole('button', { name: 'Prepare creation' });
  fireEvent.click(button);
  expect(screen.getByRole('alert').textContent).toContain('Title is required');
  expect(prepare).not.toHaveBeenCalled();
  fireEvent.change(screen.getByLabelText('Title'), { target: { value: 'Recovery' } });
  fireEvent.change(screen.getByLabelText('Summary'), { target: { value: 'Retry safely' } });
  fireEvent.change(screen.getByLabelText(/Content/), {
    target: { value: '## Recovery steps' },
  });
  fireEvent.click(screen.getByText('Show preview'));
  expect(screen.getByText('Recovery steps')).toBeTruthy();
  fireEvent.click(screen.getByText('Write'));
  expect(screen.getByDisplayValue('## Recovery steps')).toBeTruthy();
  fireEvent.click(button);
  await waitFor(() =>
    expect(prepare).toHaveBeenCalledWith(
      expect.objectContaining({
        projectId: null,
        draft: expect.objectContaining({
          content: '## Recovery steps',
          importance: 'medium',
          confidence: 0.8,
        }),
      }),
    ),
  );
  expect(onProposal).not.toHaveBeenCalled();
  client.clear();
});
