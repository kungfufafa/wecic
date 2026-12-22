import { invalidateCachedPaths, onLocalInvalidation } from '@/lib/device-cache';

describe('local cache invalidation', () => {
  it('notifies subscribers with normalized paths and supports unsubscribe', () => {
    const received: string[][] = [];
    const unsubscribe = onLocalInvalidation((paths) => {
      received.push(paths);
    });

    invalidateCachedPaths('202301001', ['/dashboard', 'attendance/today', '', '/class/']);
    expect(received).toEqual([['dashboard', 'attendance/today', 'class/']]);

    invalidateCachedPaths('202301001', ['', '/']);
    expect(received).toHaveLength(1);

    unsubscribe();
    invalidateCachedPaths('202301001', ['exam']);
    expect(received).toHaveLength(1);
  });
});
