import { useEffect, useRef, useState } from 'react';
import { getImportPreview } from '../api/import';
import { errorText } from '../components/import/importFormat';

interface Preview { key: string; url: string | null; error: string | null }

/**
 * The stretched preview of one frame. Rendering is slow and cannot be stopped, so one is asked for at a time: walking
 * through a group with the arrow keys renders the frame in hand and then the one stopped at, not all between.
 */
export function useImportPreview(runId: number | null, itemId: number | null): { url: string | null; error: string | null; loading: boolean } {
  const [preview, setPreview] = useState<Preview | null>(null);
  const wanted = useRef<{ key: string; runId: number; itemId: number } | null>(null);
  const loading = useRef(false);
  const url = useRef<string | null>(null);
  const key = runId === null || itemId === null ? null : `${runId}:${itemId}`;

  useEffect(() => {
    const release = () => {
      if (url.current) URL.revokeObjectURL(url.current);
      url.current = null;
    };
    const pump = () => {
      const want = wanted.current;
      if (loading.current || !want) return;
      loading.current = true;
      getImportPreview(want.runId, want.itemId)
        .then((bytes) => {
          if (wanted.current?.key !== want.key) return;
          release();
          url.current = URL.createObjectURL(new Blob([bytes], { type: 'image/jpeg' }));
          setPreview({ key: want.key, url: url.current, error: null });
        })
        .catch((err) => {
          console.error('[useImportPreview] get_import_preview failed:', err);
          if (wanted.current?.key === want.key) setPreview({ key: want.key, url: null, error: errorText(err) });
        })
        .finally(() => {
          loading.current = false;
          if (wanted.current && wanted.current.key !== want.key) pump();
        });
    };
    wanted.current = key === null || runId === null || itemId === null ? null : { key, runId, itemId };
    pump();
    return () => {
      wanted.current = null;
      release();
      setPreview(null);
    };
  }, [key, runId, itemId]);

  const mine = preview?.key === key ? preview : null;
  return { url: mine?.url ?? null, error: mine?.error ?? null, loading: key !== null && mine === null };
}
