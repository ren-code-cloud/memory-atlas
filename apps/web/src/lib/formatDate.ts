export function formatMemoryDate(isoDate: string): string {
  const date = dateOnlyAsUtc(isoDate);
  return date.toLocaleDateString('en-US', {
    month: 'long',
    day: 'numeric',
    year: 'numeric',
    timeZone: 'UTC',
  });
}

export function formatTimelineDate(isoDate: string): { day: string; month: string } {
  const date = dateOnlyAsUtc(isoDate);
  return {
    day: date.toLocaleDateString('en-US', { day: 'numeric', timeZone: 'UTC' }),
    month: date.toLocaleDateString('en-US', { month: 'short', timeZone: 'UTC' }),
  };
}

/** Keeps a date-only value stable when formatters explicitly use UTC. */
function dateOnlyAsUtc(isoDate: string): Date {
  const [year, month, day] = isoDate.split('-').map(Number);
  return new Date(Date.UTC(year, month - 1, day));
}
