import { useCallback, useState } from 'react';
import { pickDirectory } from '../api/desktop';
import { isTauri } from '../utils/platform';

/** Choose a folder the way each host does: the system dialog on the desktop, `FolderBrowserModal` on the web. */
export function useFolderChoice(onChoose: (path: string) => void, onError: (err: unknown) => void) {
  const [browsing, setBrowsing] = useState(false);
  const choose = useCallback(async () => {
    if (!isTauri) { setBrowsing(true); return; }
    try {
      const picked = await pickDirectory();
      if (picked) onChoose(picked);
    } catch (err) {
      console.error('[useFolderChoice] the folder dialog failed:', err);
      onError(err);
    }
  }, [onChoose, onError]);
  return {
    choose,
    browser: {
      isOpen: browsing,
      onClose: () => setBrowsing(false),
      onSelect: (path: string) => { setBrowsing(false); onChoose(path); },
    },
  };
}
