import {
  archiveDatasetInvalidationPaths,
  invalidateCachedPaths,
  invalidateOwnerCache,
  onLocalInvalidation,
} from '@/lib/device-cache';

describe('local cache invalidation', () => {
  it('notifies subscribers with normalized paths and supports unsubscribe', () => {
    const received: string[][] = [];
    const unsubscribe = onLocalInvalidation((paths) => {
      received.push(paths);
    });

    invalidateCachedPaths('202301001', ['/dashboard', 'attendance/today', '', '/class/', '/notifications?']);
    expect(received).toEqual([['dashboard', 'attendance/today', 'class/', 'notifications?']]);

    invalidateCachedPaths('202301001', ['', '/']);
    expect(received).toHaveLength(1);

    invalidateOwnerCache('202301001');
    expect(received).toEqual([['dashboard', 'attendance/today', 'class/', 'notifications?'], ['*']]);

    unsubscribe();
    invalidateCachedPaths('202301001', ['exam']);
    expect(received).toHaveLength(2);
  });

  it('maps archived datasets to their cached mobile API paths', () => {
    expect(archiveDatasetInvalidationPaths('grades')).toEqual([
      'academic/grades',
      'academic/transcript',
      'dashboard',
      'thesis/readiness',
    ]);
    expect(archiveDatasetInvalidationPaths('meeting_detail')).toEqual([
      'meeting/',
      'assignment/pending',
      'dashboard',
      'action-items',
    ]);
    expect(archiveDatasetInvalidationPaths('announcements')).toContain('announcement?');
    expect(archiveDatasetInvalidationPaths('unknown_dataset')).toBeNull();
  });
});
