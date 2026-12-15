import { useState, useEffect, useCallback, useRef } from 'react';
import { listen, UnlistenFn } from '@tauri-apps/api/event';

/**
 * Hook genérico para queries reactivas con Tauri.
 * Reemplaza useLiveQuery de dexie-react-hooks.
 *
 * @param queryFn - Función async que hace invoke() y retorna datos
 * @param deps - Dependencias que disparan re-fetch
 * @param eventNames - Eventos Tauri que disparan re-fetch (reactividad)
 */
export function useTauriQuery<T>(
  queryFn: () => Promise<T>,
  deps: unknown[],
  eventNames: string[] = []
): { data: T | undefined; isLoading: boolean; reload: () => Promise<void> } {
  const [data, setData] = useState<T | undefined>(undefined);
  const [isLoading, setIsLoading] = useState(true);
  const mountedRef = useRef(true);

  const dataRef = useRef<T | undefined>(undefined);
  // Contador de petición: solo la última carga lanzada puede aplicar su
  // resultado. Sin él, una respuesta lenta del contexto anterior (otro vídeo,
  // otro filtro) llegaba después y pisaba a la nueva.
  const requestRef = useRef(0);
  const load = useCallback(async () => {
    const request = ++requestRef.current;
    if (dataRef.current === undefined) setIsLoading(true);
    try {
      const result = await queryFn();
      if (mountedRef.current && request === requestRef.current) {
        dataRef.current = result;
        setData(result);
      }
    } catch (error) {
      console.error('useTauriQuery error:', error);
    } finally {
      if (mountedRef.current && request === requestRef.current) {
        setIsLoading(false);
      }
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, deps);

  useEffect(() => {
    mountedRef.current = true;
    // Los datos anteriores se dejan a la vista mientras llega la respuesta
    // nueva: vaciarlos aquí hacía parpadear la galería y el canvas en cada
    // cambio de filtro o de imagen. El contador de petición ya impide que una
    // respuesta vieja pise a la nueva.
    load();
    return () => {
      mountedRef.current = false;
      // Invalida cualquier carga en vuelo de esta versión de las dependencias.
      // (es un contador, no un nodo del DOM: el aviso de la regla no aplica)
      // eslint-disable-next-line react-hooks/exhaustive-deps
      requestRef.current++;
    };
  }, [load]);

  // Escuchar eventos Tauri para reactividad
  useEffect(() => {
    if (eventNames.length === 0) return;

    const unlisteners: Promise<UnlistenFn>[] = eventNames.map((name) =>
      listen(name, () => {
        if (mountedRef.current) {
          load();
        }
      })
    );

    return () => {
      unlisteners.forEach((p) => p.then((unlisten) => unlisten()));
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [load, ...eventNames]);

  return { data, isLoading, reload: load };
}
