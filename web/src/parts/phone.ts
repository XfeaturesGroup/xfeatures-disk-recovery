import { useSyncExternalStore } from 'react';

const narrow = matchMedia('(max-width: 820px)');

export const usePhone = () =>
  useSyncExternalStore(
    (f) => {
      narrow.addEventListener('change', f);
      return () => narrow.removeEventListener('change', f);
    },
    () => narrow.matches,
  );
